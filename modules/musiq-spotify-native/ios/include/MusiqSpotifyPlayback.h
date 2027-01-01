#include <stddef.h>
#include <stdint.h>

int32_t musiq_spotify_prepare_track(
    const char *track_uri,
    const char *access_token,
    const char *refresh_token,
    uint64_t expires_at_ms,
    double duration_seconds,
    const char *cache_dir,
    char *output,
    size_t output_capacity,
    char *error_out,
    size_t error_capacity);

int32_t musiq_spotify_start_track(
    const char *track_uri,
    const char *access_token,
    const char *refresh_token,
    uint64_t expires_at_ms,
    double duration_seconds,
    char *output,
    size_t output_capacity,
    char *error_out,
    size_t error_capacity);

int32_t musiq_spotify_player_action(
    const char *action,
    const char *value,
    char *output,
    size_t output_capacity,
    char *error_out,
    size_t error_capacity);

int32_t musiq_spotify_load_playlist_tracks(
    const char *playlist_uri,
    const char *access_token,
    const char *refresh_token,
    uint64_t expires_at_ms,
    char *output,
    size_t output_capacity,
    char *error_out,
    size_t error_capacity);

int32_t musiq_spotify_query_catalog(
    const char *operation,
    const char *variables_json,
    const char *access_token,
    const char *refresh_token,
    uint64_t expires_at_ms,
    char *output,
    size_t output_capacity,
    char *error_out,
    size_t error_capacity);

int32_t musiq_spotify_auth_action(
    const char *action,
    const char *value,
    char *output,
    size_t output_capacity,
    char *error_out,
    size_t error_capacity);
