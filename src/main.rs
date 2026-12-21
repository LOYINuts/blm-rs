//! blm-rs: An unofficial lightweight, portable, native Bilibili Music desktop client
//! built with Rust, CPUI 0.4, Symphonia, and Rodio.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod bili;
mod covers;
mod i18n;
mod logging;
mod lyrics;
mod models;
mod platform;
mod state;
mod storage;
mod ui;
mod update;
mod wake;

use cpui_desktop::{Acquired, SingleInstance};

fn main() {
    if let Err(err) = run() {
        logging::error(format!("startup failed: {err:#}"));
        logging::flush();
        eprintln!("blm-rs failed to start: {err:#}");
        persist_startup_error(&format!("{err:#}"));
        std::process::exit(1);
    }
}

/// Last-resort diagnostic: on release builds the Windows subsystem hides `eprintln!`, and if
/// storage resolution failed before `logging::init` there is no log directory yet, so the failure
/// would otherwise be invisible. Append it to a stable path under the temp dir.
fn persist_startup_error(detail: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("blm-rs-startup-error.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(
            file,
            "[{}] startup failed: {detail}",
            storage::now_unix_secs()
        );
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Prevent duplicate audio instances: if another blm-rs is already open, focus it and exit.
    let (single, lock_error) = match SingleInstance::acquire("io.blmrs.blm-rs") {
        Ok(Acquired::Held(instance)) => (Some(instance), None),
        Ok(Acquired::Forwarded) => return Ok(()),
        Err(err) => (None, Some(err.to_string())),
    };

    // Resolve storage once before UI startup so early panics are logged without duplicate dir
    // probes.
    let storage = storage::AppStorage::new()?;
    logging::init(storage.data_dir());
    logging::info(format!("starting blm-rs v{}", env!("CARGO_PKG_VERSION")));
    if let Some(err) = lock_error {
        logging::warn(format!(
            "single-instance lock unavailable; continuing without it: {err}"
        ));
    }

    let icon = ui::theme::load_app_icon();
    // Tray is created inside `App::update` once the platform event loop is running (required on
    // macOS `NSStatusItem` and recommended across all desktop targets).
    let app = ui::BlmApp::with_storage(storage, single, icon, true)?;
    let options = app.window_options();
    let result = cpui::run(options, app);
    if let Err(err) = &result {
        logging::error(format!("ui loop failed: {err:#}"));
        logging::flush();
    }
    result?;
    Ok(())
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use std::collections::HashMap;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "Live network test against Bilibili API and DASH audio decoder"]
    async fn test_live_bilibili_pipeline() {
        let client = bili::BiliClient::new(HashMap::new()).expect("client init");

        // 1. Bilibili Hot Chart (`music.bilibili.com/pc/rank`) and Music Channel Feed
        // (`bilibili.com/c/music/`).
        let (periods, hot_chart) = client
            .fetch_music_center_chart(1)
            .await
            .expect("music center hot chart");
        assert!(!periods.is_empty() && !hot_chart.is_empty());
        println!(
            "Hot chart: {} periods (latest #{} id={}), {} tracks",
            periods.len(),
            periods[0].period,
            periods[0].list_id,
            hot_chart.len()
        );

        let feed = client
            .fetch_music_channel_feed(1)
            .await
            .expect("music channel feed");
        println!("Music channel feed count: {}", feed.len());
        assert!(!feed.is_empty());

        let ranking = client.fetch_music_ranking().await.expect("music ranking");
        println!("Ranking count: {}", ranking.len());
        assert!(!ranking.is_empty(), "ranking should not be empty");
        println!(
            "Top 1: {} - {} ({})",
            ranking[0].title, ranking[0].artist, ranking[0].bvid
        );

        // 2. WBI Search
        let search = client
            .search_videos("周杰伦 晴天", 1)
            .await
            .expect("search");
        println!("Search count: {}", search.len());
        assert!(!search.is_empty(), "search should not be empty");

        // 3. Video detail & multi-P
        let bvid = ranking[0].bvid.clone();
        let detail = client
            .fetch_video_detail(&bili::api::VideoInput::Bvid(bvid.clone()))
            .await
            .expect("video detail");
        assert!(!detail.pages.is_empty(), "video detail should have pages");
        println!(
            "Detail: {} ({} pages), cid={}",
            detail.title,
            detail.pages.len(),
            detail.pages[0].cid
        );
        let cid = detail.pages[0].cid;
        assert!(cid > 0);

        // 4. Cold start via 2 MB HTTP Range sliding-window stream (0 disk audio files!)
        let meta_cache = audio::StreamMetaCache::default();
        let rt_handle = tokio::runtime::Handle::current();
        let t0 = std::time::Instant::now();
        let (cold_stream, q_label) = audio::open_accelerated_stream(
            &client,
            &meta_cache,
            rt_handle.clone(),
            &bvid,
            cid,
            models::AudioQuality::High,
        )
        .await
        .expect("cold Range stream");
        println!("Cold Range stream ready in {:?} ({q_label})", t0.elapsed());

        tokio::task::spawn_blocking(move || {
            let mut decoder =
                audio::open_stream_decoder(cold_stream).expect("decode cold Bilibili DASH stream");
            let sample_count = (&mut decoder).take(4096).count();
            assert_eq!(sample_count, 4096);
        })
        .await
        .expect("cold decode task");

        // 5. Warm start via cached CDN URL + HTTP Range sliding-window
        let t1 = std::time::Instant::now();
        let (warm_stream, warm_label) = audio::open_accelerated_stream(
            &client,
            &meta_cache,
            rt_handle,
            &bvid,
            cid,
            models::AudioQuality::High,
        )
        .await
        .expect("warm Range stream");
        println!(
            "Warm Range stream ready in {:?} ({warm_label})",
            t1.elapsed()
        );

        tokio::task::spawn_blocking(move || {
            let mut decoder =
                audio::open_stream_decoder(warm_stream).expect("decode warm Bilibili DASH stream");
            let sample_count = (&mut decoder).take(4096).count();
            assert_eq!(sample_count, 4096);
        })
        .await
        .expect("warm decode task");

        // 6. Live smart LRC lyrics resolution (LRCLIB + NetEase)
        let top_track = hot_chart[0].to_placeholder_track();
        let extracted = lyrics::extract_song_query(&top_track, None);
        println!(
            "Lyrics query for hot #1: title={:?}, artist={:?}, query={:?}",
            extracted.title, extracted.artist, extracted.query
        );
        let (cands, _) = lyrics::search_lyrics_candidates_with_error(
            client.http(),
            &extracted.query,
            &extracted.title,
            &extracted.artist,
            top_track.duration_secs,
        )
        .await;
        println!("Found {} lyric candidates", cands.len());
        assert!(!cands.is_empty(), "should find LRC candidates for hot #1");
        let doc = lyrics::resolve_candidate_lyrics(client.http(), &cands[0])
            .await
            .expect("resolve top lyric candidate");
        println!(
            "Resolved lyrics: {} - {} ({}, synced={}, {} lines)",
            doc.matched_title,
            doc.matched_artist,
            doc.source.label(),
            doc.synced,
            doc.lines.len()
        );
        assert!(!doc.lines.is_empty());
    }
}
