#include <stdint.h>

#ifndef MUSIQ_YOUTUBE_GUEST_ENGINE_H
#define MUSIQ_YOUTUBE_GUEST_ENGINE_H

uint64_t musiq_yt_guest_engine_create(const char *data_dir, const char *cache_dir);
char *musiq_yt_guest_engine_last_error(void);
void musiq_yt_guest_engine_destroy(uint64_t handle);
char *musiq_yt_guest_engine_search(uint64_t handle, const char *query);
char *musiq_yt_guest_engine_catalog(uint64_t handle, const char *request);
char *musiq_yt_guest_engine_load(uint64_t handle, const char *track_id, uint64_t at_millis);
char *musiq_yt_guest_engine_play(uint64_t handle);
char *musiq_yt_guest_engine_pause(uint64_t handle);
char *musiq_yt_guest_engine_seek(uint64_t handle, uint64_t at_millis);
char *musiq_yt_guest_engine_set_gain(uint64_t handle, float gain);
char *musiq_yt_guest_engine_status(uint64_t handle);
char *musiq_yt_guest_engine_next_token_request(uint64_t handle);
char *musiq_yt_guest_engine_provide_token(uint64_t handle, const char *binding, const char *token);
void musiq_yt_guest_engine_free_string(char *value);

#endif
