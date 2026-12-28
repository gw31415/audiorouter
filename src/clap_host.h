#pragma once
#include <stddef.h>
#include <clap/entry.h>
#include <stdbool.h>
#include <stdint.h>

// Entry and its image must remain pinned through ar_close.
typedef struct ar_effect ar_effect;
ar_effect *ar_open(const clap_plugin_entry_t *entry, const char *path,
                   uint32_t max_frames, uint32_t *latency);
bool ar_process(ar_effect *, float *, uint32_t, const void *, size_t);
void ar_reset(ar_effect *);
void ar_close(ar_effect *);
