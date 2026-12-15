use std::sync::Arc;
use tokio::sync::Mutex;
use xtra_core::{AdblockMode, AppConfig};
use xtra_hls_proxy::m3u8::{filter_master_portrait_and_variants, parse_media_playlist, PlaylistVerdict};
use xtra_hls_proxy::shadow::{process_swap_plus_playlist, ChannelShadowState};
use xtra_hls_proxy::HlsProxyServer;
use xtra_twitch::TwitchClient;

#[tokio::test]
#[ignore]
async fn live_verify_all_three_adblock_modes() {
    let mut cfg = AppConfig::default();
    let twitch = TwitchClient::new(&cfg.gql_client_id_web, &cfg.gql_client_id_android).unwrap();
    let streams = twitch.fetch_top_streams(&["fr".into()], 5).await.unwrap();
    assert!(!streams.is_empty());
    let ch = &streams[0].channel_login;
    println!("\n=== LIVE VERIFICATION ON: {ch} ({} viewers) ===", streams[0].viewer_count);

    // 1. Test unified Swap + VOD modes end-to-end via HlsProxyServer
    for mode in [AdblockMode::Swap, AdblockMode::Vod] {
        cfg.adblock_mode = mode;
        let proxy = HlsProxyServer::start(twitch.clone(), cfg.clone()).await.unwrap();
        let master_url = proxy.live_url(ch, false);
        let m_resp = twitch.http().get(&master_url).send().await.unwrap();
        assert!(m_resp.status().is_success(), "Mode {mode:?} master HTTP {}", m_resp.status());
        let m_text = m_resp.text().await.unwrap();
        let first_var = m_text
            .lines()
            .find(|l| l.starts_with("http://127.0.0.1:"))
            .expect("variant URL");
        let vr = twitch.http().get(first_var).send().await.unwrap();
        assert!(vr.status().is_success(), "Mode {mode:?} var HTTP {}", vr.status());
        let vt = vr.text().await.unwrap();
        let p = parse_media_playlist(first_var, &vt);
        let st = proxy.live_status();
        println!(
            "  MODE {:?}: verdict={:?} ad_edge={} segs={} seq={} has_event={} eng={} in_ad={} swap_bak={} live_vod={} src='{}' q='{}'",
            mode,
            p.verdict,
            p.has_active_ad_at_live_edge,
            p.segments.len(),
            p.media_sequence,
            vt.contains("#EXT-X-PLAYLIST-TYPE"),
            st.engine_name,
            st.in_ad_break,
            st.swap_needs_backup,
            st.live_vod_active,
            st.shadow_source_label,
            st.current_quality
        );
        if mode == AdblockMode::Vod {
            assert_eq!(p.verdict, PlaylistVerdict::Clean, "Mode {mode:?} MUST be Clean!");
            assert!(!p.has_active_ad_at_live_edge, "Mode {mode:?} MUST NOT leak ads!");
        }
        if mode == AdblockMode::Vod && st.live_vod_active {
            assert!(p.segments.len() <= 180, "Live VOD must be capped to 180 segments (~30min DVR)");
            assert!(!vt.contains("#EXT-X-PLAYLIST-TYPE"), "Live VOD must strip PLAYLIST-TYPE so hls.js starts at -32s!");
        }
    }

    // 2. Test Swap backup endpoint directly (`/swap-backup/:channel.m3u8`)
    //    Exact XtraPlus Swap normal: prioritizes `android/autoplay` (360p, zero midroll ads!) routed via `/hls/live-raw`!
    cfg.adblock_mode = AdblockMode::Swap;
    let proxy = HlsProxyServer::start(twitch.clone(), cfg.clone()).await.unwrap();
    let backup_url = proxy.swap_backup_url(ch);
    let br = twitch.http().get(&backup_url).send().await.unwrap();
    assert!(br.status().is_success(), "Swap backup HTTP {}", br.status());
    let bm = br.text().await.unwrap();
    assert!(!bm.contains("audio_only"), "Swap backup MUST strip audio_only!");
    assert!(bm.contains("/hls/live-raw?u="), "Swap backup MUST route media playlists via /hls/live-raw to avoid Origin 403!");
    let (_, bvars) = filter_master_portrait_and_variants(&backup_url, &bm);
    let top_b = bvars.iter().max_by_key(|v| (v.height as u64, v.bandwidth)).expect("backup variant");
    let bvr = twitch.http().get(&top_b.url).send().await.unwrap();
    assert!(bvr.status().is_success(), "Swap backup media HTTP {}", bvr.status());
    let bvt = bvr.text().await.unwrap();
    let bp = parse_media_playlist(&top_b.url, &bvt);
    println!(
        "  SWAP BACKUP: {} ({}x{}@{}fps) verdict={:?} ad_edge={} src='{}'",
        top_b.label(),
        top_b.width,
        top_b.height,
        top_b.frame_rate as u32,
        bp.verdict,
        bp.has_active_ad_at_live_edge,
        proxy.live_status().shadow_source_label
    );
    assert_eq!(bp.verdict, PlaylistVerdict::Clean, "Swap backup MUST be Clean!");
    assert!(top_b.height >= 360, "Swap backup must be video (>=360p), got {}p", top_b.height);

    // 3. Force a REAL preroll FullAd into Swap+ (using Twitch's live `web/embed` ad playlist!)
    //    and verify Swap+ immediately splices a 1080p60 CLEAN shadow with ZERO leaked ads!
    let fake_preroll_ad = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:2\n\
#EXT-X-MEDIA-SEQUENCE:1\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-07T08:30:00.000Z\n\
#EXT-X-DATERANGE:ID=\"stitched-ad-999\",CLASS=\"twitch-stitched-ad\",START-DATE=\"2026-12-07T08:30:00.000Z\",DURATION=30.0,X-TV-TWITCH-AD-POD-POSITION=\"0\",X-TV-TWITCH-AD-POD-LENGTH=\"1\",X-TV-TWITCH-AD-ROLL-TYPE=\"PREROLL\"\n\
#EXTINF:2.000,Amazon|999999999\n\
https://ad.example/ad_0.ts\n\
#EXTINF:2.000,Amazon|999999999\n\
https://ad.example/ad_1.ts\n";
    let sess = Arc::new(Mutex::new(ChannelShadowState::new(ch)));
    let out = process_swap_plus_playlist(
        &sess,
        &twitch,
        "https://edge.example/1080p60.m3u8",
        fake_preroll_ad,
        None,
        "1080p60",
        true,
    )
    .await;
    let out_parsed = parse_media_playlist("https://edge.example/1080p60.m3u8", &out);
    let st_lock = sess.lock().await;
    println!(
        "  FORCED PREROLL -> SWAP+: verdict={:?} ad_edge={} segs={} src='{}' qual='{}' in_ad={} swap_fallback={}",
        out_parsed.verdict,
        out_parsed.has_active_ad_at_live_edge,
        out_parsed.segments.len(),
        st_lock.shadow_source_label,
        st_lock.shadow_quality_label,
        st_lock.in_ad_break,
        st_lock.swap_needs_backup
    );
    assert_eq!(out_parsed.verdict, PlaylistVerdict::Clean, "Swap+ MUST replace preroll ad with Clean 1080p60 shadow!");
    assert!(!out_parsed.has_active_ad_at_live_edge);
    assert!(st_lock.in_ad_break);
    assert!(!st_lock.swap_needs_backup, "Swap+ should handle preroll directly without fallback!");
    assert!(!st_lock.shadow_source_label.is_empty(), "Shadow source label must be populated (e.g. frontpage/popout)!");

    // 4. Verify fast hover preview (`?preview=1`) has ZERO audio_only, routes via `/hls/live-raw`, and returns Clean video!
    let prev_url = proxy.preview_live_url(ch);
    let pr = twitch.http().get(&prev_url).send().await.unwrap();
    assert!(pr.status().is_success(), "Preview HTTP {}", pr.status());
    let pm = pr.text().await.unwrap();
    assert!(!pm.contains("audio_only"), "Preview master MUST strip audio_only!");
    assert!(pm.contains("/hls/live-raw?u="), "Preview master MUST route media playlists via /hls/live-raw!");
    let (_, pvars) = filter_master_portrait_and_variants(&prev_url, &pm);
    assert!(!pvars.is_empty() && pvars[0].height >= 160, "Preview must have real video variant!");
    let pv_resp = twitch.http().get(&pvars[0].url).send().await.unwrap();
    assert!(pv_resp.status().is_success(), "Preview media HTTP {}", pv_resp.status());
    let pv_txt = pv_resp.text().await.unwrap();
    let pv_p = parse_media_playlist(&pvars[0].url, &pv_txt);
    println!("  HOVER PREVIEW: {} ({}x{}) verdict={:?}", pvars[0].label(), pvars[0].width, pvars[0].height, pv_p.verdict);
    assert_eq!(pv_p.verdict, PlaylistVerdict::Clean, "Hover preview must be ad-free Clean!");

    // 5. Verify SHA-1 CloudFront Live DVR fallback resolves full DVR + low-res hover preview!
    let dvr_fb = proxy.resolve_live_dvr_fallback(ch).await;
    assert!(dvr_fb.is_some(), "SHA-1 CloudFront Live DVR fallback must resolve for {ch}!");
    let (dvr_u, dur, _, prev_u) = dvr_fb.unwrap();
    println!("  LIVE DVR FALLBACK: url={dvr_u} dur={dur}s low_res_preview={}", prev_u.is_some());
}
