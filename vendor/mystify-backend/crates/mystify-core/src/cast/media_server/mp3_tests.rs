use super::*;
use mystify_audio::{decode_file_bytes, GrowingAudio, StreamDecoder};

const TIMEOUT: Duration = Duration::from_secs(15);

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(TIMEOUT)
        .build()
        .unwrap()
}

fn check_audio(bytes: Vec<u8>, duration_ms: u64) {
    let decoded = decode_file_bytes(bytes, "mp3").unwrap();
    // Allow for encoder delay and padding on the last Vorbis page.
    assert!(decoded.duration_ms().abs_diff(duration_ms) < 200);
    assert!(decoded.samples.iter().any(|s| s.abs() > 0.01));
}

#[tokio::test]
async fn plays_mp3_before_the_rest_of_the_ogg_arrives() {
    let source = include_bytes!("../../../../mystify-audio/testdata/sweep.ogg");
    let (first, last) = source.split_at(source.len() / 2);
    let audio = GrowingAudio::in_memory();
    audio.push(first).unwrap();

    // Release the second half only after the receiver has real audio. Fail the
    // source on timeout so a regression waiting for EOF cannot hang the test.
    let writer = audio.clone();
    let (release, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if wait.recv_timeout(TIMEOUT).is_ok() {
            writer.push(last).unwrap();
            writer.finish();
        } else {
            writer.fail("no MP3 arrived before EOF");
        }
    });

    let server = MediaServer::start(0).unwrap();
    let entry = MediaEntry::mp3(StreamDecoder::growing(audio).unwrap()).unwrap();
    let (_, url) = server.register(entry, ".mp3", Ipv4Addr::LOCALHOST);
    let client = client();
    let probe = client
        .get(&url)
        .header("Range", "bytes=0-511")
        .send()
        .await
        .unwrap();
    assert_eq!(probe.status(), 206);
    assert_eq!(probe.headers()["content-range"], "bytes 0-511/*");
    let prefix = probe.bytes().await.unwrap();
    // Some receivers use a very large end position for an ordinary GET.
    let mut response = client
        .get(&url)
        .header("Range", "bytes=0-2147483647")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.content_length().is_none());
    assert_eq!(response.headers()["content-type"], "audio/mpeg");
    let mut body = Vec::new();
    while body.len() < 2048 {
        body.extend_from_slice(&response.chunk().await.unwrap().expect("early EOF"));
    }
    assert_eq!(prefix.as_ref(), &body[..512]);
    // A second connection can reread the prefix even when the encoder is
    // waiting for the missing half of the input on the first connection.
    let retry = client
        .get(&url)
        .header("Range", "bytes=0-511")
        .send()
        .await
        .unwrap();
    assert_eq!(retry.bytes().await.unwrap(), prefix);
    release.send(()).unwrap();
    body.extend_from_slice(&response.bytes().await.unwrap());

    let tail = client
        .get(&url)
        .header("Range", "bytes=-128")
        .send()
        .await
        .unwrap();
    assert_eq!(tail.status(), 206);
    assert_eq!(
        tail.bytes().await.unwrap().as_ref(),
        &body[body.len() - 128..]
    );
    check_audio(body, 12_000);
}

#[tokio::test]
async fn samsung_download_gets_an_exact_size_for_head_and_open_ranges() {
    let source = include_bytes!("../../../../mystify-audio/testdata/sweep.ogg");
    let (first, last) = source.split_at(source.len() / 2);
    let audio = GrowingAudio::in_memory();
    audio.push(first).unwrap();
    let entry = MediaEntry::mp3(StreamDecoder::growing(audio.clone()).unwrap()).unwrap();
    assert_eq!(entry.len(), None);
    let finish = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        audio.push(last).unwrap();
        audio.finish();
    };
    let (profile, ()) = tokio::join!(entry.sized_mp3(12_000), finish);
    let profile = profile.unwrap();
    assert_eq!(entry.len(), Some(profile.size));
    let server = MediaServer::start(0).unwrap();
    let (_, url) = server.register_resource(entry, ".mp3", Ipv4Addr::LOCALHOST, Some(profile));
    let client = client();
    let head = client.head(&url).send().await.unwrap();
    assert_eq!(head.status(), 200);
    assert_eq!(head.headers()["content-length"], profile.size.to_string());
    let first = client
        .get(&url)
        .header("Range", "bytes=0-511")
        .send()
        .await
        .unwrap();
    assert_eq!(
        first.headers()["content-range"],
        format!("bytes 0-511/{}", profile.size)
    );
    let first = first.bytes().await.unwrap();
    let get = client
        .get(&url)
        .header("Range", "bytes=0-")
        .send()
        .await
        .unwrap();
    assert_eq!(get.status(), 206);
    assert_eq!(get.content_length(), Some(profile.size));
    let body = get.bytes().await.unwrap();
    assert_eq!(body.len() as u64, profile.size);
    assert_eq!(&body[..512], first.as_ref());
    check_audio(body.to_vec(), 12_000);
    let bad = client
        .get(&url)
        .header("Range", format!("bytes={}-", profile.size))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 416);
}

#[tokio::test]
async fn a_late_download_failure_reaches_the_session_and_retries() {
    let audio = GrowingAudio::in_memory();
    let source = include_bytes!("../../../../mystify-audio/testdata/sweep.ogg");
    audio.push(&source[..source.len() / 2]).unwrap();
    let decoder = StreamDecoder::growing(audio.clone()).unwrap();
    let server = MediaServer::start(0).unwrap();
    let (key, url) = server.register(
        MediaEntry::mp3(decoder).unwrap(),
        ".mp3",
        Ipv4Addr::LOCALHOST,
    );
    let client = client();
    let mut response = client.get(&url).send().await.unwrap();
    assert!(response.chunk().await.unwrap().is_some());
    audio.fail("download interrupted");
    let _ = response.bytes().await;
    assert!(server.error(&key).unwrap().contains("download interrupted"));
    assert_eq!(client.get(&url).send().await.unwrap().status(), 500);
    server.clear();
    assert_eq!(client.get(&url).send().await.unwrap().status(), 404);
}

#[tokio::test]
async fn cached_flac_reports_the_mp3_length_and_serves_consistent_ranges() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mystify-audio/testdata/sweep.flac");
    let decoder = StreamDecoder::cached(File::open(path).unwrap()).unwrap();
    let server = MediaServer::start(0).unwrap();
    let (key, url) = server.register(
        MediaEntry::mp3(decoder).unwrap(),
        ".mp3",
        Ipv4Addr::LOCALHOST,
    );
    let client = client();
    let wrong_token = url.replace(&server.state.token, "invalid");
    assert_eq!(client.get(wrong_token).send().await.unwrap().status(), 403);

    let head = client.head(&url).send().await.unwrap();
    assert_eq!(head.status(), 200);
    assert_eq!(head.headers()["content-type"], "audio/mpeg");
    let len: usize = head.headers()["content-length"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(server.hits(), 0);

    let range = client
        .get(&url)
        .header("Range", "bytes=100-511")
        .send()
        .await
        .unwrap();
    assert_eq!(range.status(), 206);
    assert_eq!(
        range.headers()["content-range"],
        format!("bytes 100-511/{len}")
    );
    let body = client
        .get(&url)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(body.len(), len);
    assert_eq!(range.bytes().await.unwrap().as_ref(), &body[100..512]);
    check_audio(body.to_vec(), 6_000);

    let past_end = client
        .get(&url)
        .header("Range", format!("bytes={len}-"))
        .send()
        .await
        .unwrap();
    assert_eq!(past_end.status(), 416);
    assert_eq!(
        past_end.headers()["content-range"],
        format!("bytes */{len}")
    );
    server.unregister(&key);
    assert_eq!(client.get(&url).send().await.unwrap().status(), 404);
}

/// Measure the whole local delivery path, from opening the source to the
/// first body bytes and to EOF. Run in release mode with --ignored --nocapture.
#[tokio::test]
#[ignore = "loopback performance measurement"]
async fn benchmark_cast_mp3() {
    let server = MediaServer::start(0).unwrap();
    let client = client();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mystify-audio/testdata/sweep.ogg");
    let mut first = Vec::new();
    let mut total = Duration::ZERO;
    for _ in 0..20 {
        let start = std::time::Instant::now();
        let decoder = StreamDecoder::cached(File::open(&path).unwrap()).unwrap();
        let entry = MediaEntry::mp3(decoder).unwrap();
        let (key, url) = server.register(entry, ".mp3", Ipv4Addr::LOCALHOST);
        let mut response = client
            .get(url)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let mut bytes = response.chunk().await.unwrap().unwrap().len() as u64;
        first.push(start.elapsed());
        while let Some(chunk) = response.chunk().await.unwrap() {
            bytes += chunk.len() as u64;
        }
        total += start.elapsed();
        assert!(bytes > 280_000 && bytes < 300_000);
        server.unregister(&key);
    }
    first.sort_unstable();
    println!(
        "20 × 12 s Ogg to MP3, first bytes p50 {:?}, p95 {:?}, total {:?}, {:.1}× real time",
        first[9],
        first[18],
        total,
        240. / total.as_secs_f64()
    );
}
