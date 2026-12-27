// C ABI of the tourbillon Rust staticlib (src/ffi.rs). Main thread only.
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <stddef.h>

char *tb_init(bool no_keys);
void tb_shutdown(void);
void tb_free_string(char *s);
void tb_free_bytes(uint8_t *p, size_t len);
void tb_reindex(bool force);

char *tb_query(const char *q);
bool tb_needs_confirmation(const char *id);
char *tb_activate(const char *id, int32_t pid);
char *tb_snap_list(const char *q);

bool tb_clip_poll(void);
void tb_clip_save(void);
char *tb_clip_list(const char *q);
bool tb_clip_copy(uint64_t id);
bool tb_clip_delete(uint64_t id);
void tb_clip_clear(void);
uint8_t *tb_clip_image(uint64_t id, size_t *len);
void tb_post_paste(void);

char *tb_config_get(void);
char *tb_config_set(const char *json, uint64_t generation);
uint64_t tb_config_generation(void);
char *tb_shortcut_glyphs(const char *s);
char *tb_shortcut_make(uint16_t key_code, uint8_t mods);
char *tb_shortcut_parse(const char *s);
char *tb_key_make(uint16_t key_code, uint8_t mods);

void tb_set_hotkey_callback(void (*cb)(uint32_t));
char *tb_keys_refresh(void);
char *tb_keys_status(void);
bool tb_keys_running(void);
void tb_keys_set_recording(bool on);
bool tb_request_accessibility(void);
char *tb_mouse_refresh(void);
void tb_mouse_set_capturing(bool on);
// kind: 0 down, 1 up, 2 drag (pointer at x, y in window points), 3 wheel.
char *tb_mouse_capture(uint8_t kind, uint8_t button, double x, double y);

// Performance monitor (thread-safe; sampling runs on a background thread).
// needs: 1 temperatures, 2 extras (thermal, fans, load), 4 top processes,
// 8 clocks + memory bandwidth.
void tb_perf_start(uint32_t interval_ms, uint32_t needs);
void tb_perf_stop(void);
uint64_t tb_perf_seq(void);
char *tb_perf_latest(void);
char *tb_perf_history(void);
