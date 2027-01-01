use std::ffi::{c_char, c_int, c_ulonglong, CStr};
use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::Mutex;

use mystify_core::login::StoredSession;
use mystify_core::{ApiClient, AuthSession, SpClient};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

static PREPARE_LOCK: Mutex<()> = Mutex::new(());

fn fetch_and_write_wav(
    track_uri: &str,
    access_token: &str,
    refresh_token: &str,
    expires_at_ms: u64,
    output_path: &Path,
) -> Result<(), String> {
    if !track_uri.starts_with("spotify:track:") {
        return Err("Expected a Spotify track URI.".into());
    }
    if access_token.is_empty() || refresh_token.is_empty() {
        return Err("Connect Spotify again before playing this track.".into());
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| format!("Could not start the Spotify audio runtime: {error}"))?;
    let track_uri_owned = track_uri.to_owned();
    let access_token_owned = access_token.to_owned();
    let refresh_token_owned = refresh_token.to_owned();
    let (_, audio) = runtime.block_on(async move {
        let session = StoredSession {
            access_token: access_token_owned,
            refresh_token: refresh_token_owned,
            expires_at_ms,
            scope: None,
            username: None,
        };
        let session = AuthSession::from_stored_session(session);
        let client = SpClient::new(ApiClient::from_session(&session));
        client
            .stream_audio(&track_uri_owned, None, |_format, _progressive_audio| {})
            .await
            .map_err(|error| error.to_string())
    })?;

    let ogg_bytes = audio.to_vec().map_err(|error| {
        format!("Mystify's decrypted Spotify stream could not be read: {error}")
    })?;
    write_decoded_wav(&ogg_bytes, output_path).map_err(|error| {
        format!(
            "Spotify audio was decrypted but could not be decoded for the mobile player: {error}"
        )
    })?;
    Ok(())
}

fn load_playlist_tracks_json(
    playlist_uri: &str,
    access_token: &str,
    refresh_token: &str,
    expires_at_ms: u64,
) -> Result<String, String> {
    if !playlist_uri.starts_with("spotify:playlist:") {
        return Err("Expected a Spotify playlist URI.".into());
    }
    if access_token.is_empty() || refresh_token.is_empty() {
        return Err("Connect Spotify again before loading this playlist.".into());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| format!("Could not start the Spotify catalog runtime: {error}"))?;
    let playlist_uri = playlist_uri.to_owned();
    let access_token = access_token.to_owned();
    let refresh_token = refresh_token.to_owned();
    runtime.block_on(async move {
        let session = StoredSession {
            access_token,
            refresh_token,
            expires_at_ms,
            scope: None,
            username: None,
        };
        let session = AuthSession::from_stored_session(session);
        let api = ApiClient::from_session(&session);
        let sp = SpClient::new(api.clone());
        let page = mystify_core::catalog::load_playlist(&sp, &api, &playlist_uri)
            .await
            .map_err(|error| error.to_string())?;
        let tracks: Vec<_> = page
            .tracks
            .into_iter()
            .filter(|track| track.playable && track.uri.starts_with("spotify:track:"))
            .map(|track| {
                serde_json::json!({
                    "uri": track.uri,
                    "title": track.title,
                    "artist": track.artist_names,
                    "album": track.album.map(|album| album.name).unwrap_or_default(),
                    "durationMs": track.duration_ms,
                    "artwork": track.art.pick(300).unwrap_or_default(),
                })
            })
            .collect();
        serde_json::to_string(&tracks).map_err(|error| error.to_string())
    })
}

fn write_decoded_wav(ogg_bytes: &[u8], output_path: &Path) -> Result<(), String> {
    let stream = MediaSourceStream::new(
        Box::new(Cursor::new(ogg_bytes.to_vec())),
        MediaSourceStreamOptions::default(),
    );
    let mut hint = Hint::new();
    hint.with_extension("ogg");
    let mut probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|error| format!("Spotify Ogg stream could not be opened: {error}"))?;
    let format = &mut probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|track| track.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "Spotify stream did not contain a supported audio track.".to_string())?;
    let track_id = track.id;
    let codec_params = track.codec_params.clone();
    let sample_rate = codec_params.sample_rate.unwrap_or(44_100);
    let channels = codec_params
        .channels
        .ok_or_else(|| "Spotify stream did not include an audio channel layout.".to_string())?
        .count();
    let channels = u16::try_from(channels).map_err(|_| "Unsupported Spotify channel count.")?;
    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|error| format!("Spotify audio decoder could not be created: {error}"))?;
    let spec = hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let temporary_path = output_path.with_extension("wav.partial");
    let mut writer = hound::WavWriter::create(&temporary_path, spec)
        .map_err(|error| format!("Could not create the Spotify audio cache file: {error}"))?;

    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(error) => {
                return Err(format!(
                    "Spotify audio stream failed while decoding: {error}"
                ))
            }
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = decoder
            .decode(&packet)
            .map_err(|error| format!("Spotify audio packet could not be decoded: {error}"))?;
        let mut samples = SampleBuffer::<i16>::new(decoded.capacity() as u64, *decoded.spec());
        samples.copy_interleaved_ref(decoded);
        for sample in samples.samples() {
            writer
                .write_sample(*sample)
                .map_err(|error| format!("Could not write decoded Spotify audio: {error}"))?;
        }
    }

    writer
        .finalize()
        .map_err(|error| format!("Could not finish the Spotify audio cache file: {error}"))?;
    fs::rename(&temporary_path, output_path)
        .map_err(|error| format!("Could not finalize the Spotify audio cache file: {error}"))?;
    Ok(())
}

unsafe fn string_argument<'a>(value: *const c_char, name: &str) -> Result<&'a str, String> {
    if value.is_null() {
        return Err(format!("Missing {name}."));
    }
    CStr::from_ptr(value)
        .to_str()
        .map_err(|_| format!("{name} was not valid UTF-8."))
}

unsafe fn prepare_from_c(
    track_uri: *const c_char,
    access_token: *const c_char,
    refresh_token: *const c_char,
    expires_at_ms: u64,
    cache_dir: *const c_char,
) -> Result<String, String> {
    let track_uri = string_argument(track_uri, "Spotify track URI")?;
    let access_token = string_argument(access_token, "Spotify access token")?;
    let refresh_token = string_argument(refresh_token, "Spotify refresh token")?;
    let cache_dir = string_argument(cache_dir, "audio cache directory")?;
    let track_id = track_uri
        .strip_prefix("spotify:track:")
        .ok_or_else(|| "Expected a Spotify track URI.".to_string())?;
    if track_id.is_empty() || !track_id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err("Spotify track URI contained an invalid track ID.".into());
    }
    fs::create_dir_all(cache_dir)
        .map_err(|error| format!("Could not create audio cache: {error}"))?;
    let output_path = Path::new(cache_dir).join(format!("spotify-{track_id}.wav"));
    let _prepare = PREPARE_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    for entry in fs::read_dir(cache_dir)
        .map_err(|error| format!("Could not read audio cache: {error}"))?
        .flatten()
    {
        let path = entry.path();
        if path != output_path && path.extension().is_some_and(|extension| extension == "wav") {
            let _ = fs::remove_file(path);
        }
    }
    if !output_path.is_file() {
        fetch_and_write_wav(
            track_uri,
            access_token,
            refresh_token,
            expires_at_ms,
            &output_path,
        )?;
    }
    Ok(output_path.to_string_lossy().into_owned())
}

/// Runs Mystify's license -> CDN -> PlayPlay decrypt path, then writes local PCM for Expo Audio.
/// Returns zero on success and -1 on failure; native platform wrappers retrieve the file path.
#[no_mangle]
pub unsafe extern "C" fn musiq_spotify_prepare_track(
    track_uri: *const c_char,
    access_token: *const c_char,
    refresh_token: *const c_char,
    expires_at_ms: c_ulonglong,
    cache_dir: *const c_char,
    error_out: *mut c_char,
    error_capacity: usize,
) -> c_int {
    match prepare_from_c(
        track_uri,
        access_token,
        refresh_token,
        expires_at_ms,
        cache_dir,
    ) {
        Ok(_) => 0,
        Err(error) => {
            if !error_out.is_null() && error_capacity > 0 {
                let bytes = error.as_bytes();
                let count = bytes.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn musiq_spotify_load_playlist_tracks(
    playlist_uri: *const c_char,
    access_token: *const c_char,
    refresh_token: *const c_char,
    expires_at_ms: c_ulonglong,
    output: *mut c_char,
    output_capacity: usize,
    error_out: *mut c_char,
    error_capacity: usize,
) -> c_int {
    let result = (|| -> Result<String, String> {
        let playlist_uri = string_argument(playlist_uri, "Spotify playlist URI")?;
        let access_token = string_argument(access_token, "Spotify access token")?;
        let refresh_token = string_argument(refresh_token, "Spotify refresh token")?;
        load_playlist_tracks_json(playlist_uri, access_token, refresh_token, expires_at_ms)
    })();
    match result {
        Ok(json) if !output.is_null() && output_capacity > json.len() => {
            std::ptr::copy_nonoverlapping(json.as_ptr(), output.cast::<u8>(), json.len());
            *output.add(json.len()) = 0;
            0
        }
        Ok(_) => {
            let message = "Spotify playlist response exceeded the native buffer.";
            if !error_out.is_null() && error_capacity > 0 {
                let count = message.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(message.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
        Err(error) => {
            if !error_out.is_null() && error_capacity > 0 {
                let bytes = error.as_bytes();
                let count = bytes.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_expo_modules_musiqspotify_SpotifyNativeBridge_prepareTrack<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    track_uri: jni::objects::JString<'local>,
    access_token: jni::objects::JString<'local>,
    refresh_token: jni::objects::JString<'local>,
    expires_at_ms: jni::sys::jlong,
    cache_dir: jni::objects::JString<'local>,
) -> jni::sys::jstring {
    let result = (|| -> Result<String, String> {
        let track_uri: String = env
            .get_string(&track_uri)
            .map_err(|error| error.to_string())?
            .into();
        let access_token: String = env
            .get_string(&access_token)
            .map_err(|error| error.to_string())?
            .into();
        let refresh_token: String = env
            .get_string(&refresh_token)
            .map_err(|error| error.to_string())?
            .into();
        let cache_dir: String = env
            .get_string(&cache_dir)
            .map_err(|error| error.to_string())?
            .into();
        let track_uri_c = std::ffi::CString::new(track_uri).map_err(|error| error.to_string())?;
        let access_token_c =
            std::ffi::CString::new(access_token).map_err(|error| error.to_string())?;
        let refresh_token_c =
            std::ffi::CString::new(refresh_token).map_err(|error| error.to_string())?;
        let cache_dir_c = std::ffi::CString::new(cache_dir).map_err(|error| error.to_string())?;
        let mut error = [0_i8; 2048];
        let status = unsafe {
            musiq_spotify_prepare_track(
                track_uri_c.as_ptr(),
                access_token_c.as_ptr(),
                refresh_token_c.as_ptr(),
                expires_at_ms as u64,
                cache_dir_c.as_ptr(),
                error.as_mut_ptr(),
                error.len(),
            )
        };
        if status != 0 {
            return Err(unsafe { CStr::from_ptr(error.as_ptr()) }
                .to_string_lossy()
                .into_owned());
        }
        let track_id = track_uri_c
            .to_str()
            .ok()
            .and_then(|uri| uri.strip_prefix("spotify:track:"))
            .ok_or_else(|| "Invalid Spotify track URI.".to_string())?;
        Ok(
            Path::new(cache_dir_c.to_str().map_err(|error| error.to_string())?)
                .join(format!("spotify-{track_id}.wav"))
                .to_string_lossy()
                .into_owned(),
        )
    })();

    match result {
        Ok(path) => env
            .new_string(path)
            .map(|value| value.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            let _ = env.throw_new("java/lang/RuntimeException", message);
            std::ptr::null_mut()
        }
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_expo_modules_musiqspotify_SpotifyNativeBridge_loadPlaylistTracks<
    'local,
>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    playlist_uri: jni::objects::JString<'local>,
    access_token: jni::objects::JString<'local>,
    refresh_token: jni::objects::JString<'local>,
    expires_at_ms: jni::sys::jlong,
) -> jni::sys::jstring {
    let result = (|| -> Result<String, String> {
        let playlist_uri: String = env
            .get_string(&playlist_uri)
            .map_err(|error| error.to_string())?
            .into();
        let access_token: String = env
            .get_string(&access_token)
            .map_err(|error| error.to_string())?
            .into();
        let refresh_token: String = env
            .get_string(&refresh_token)
            .map_err(|error| error.to_string())?
            .into();
        load_playlist_tracks_json(
            &playlist_uri,
            &access_token,
            &refresh_token,
            expires_at_ms as u64,
        )
    })();
    match result {
        Ok(json) => env
            .new_string(json)
            .map(|value| value.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            let _ = env.throw_new("java/lang/RuntimeException", message);
            std::ptr::null_mut()
        }
    }
}
