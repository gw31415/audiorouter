#ifndef AUDIO_DEVICE_OPTIONS_H
#define AUDIO_DEVICE_OPTIONS_H
/*
 * DeviceOptions v1. A provider declares Info.plist[AudioDeviceOptions] with
 * ABIVersion = 1, Library (one file in Contents/Frameworks), LibrarySHA256
 * (hex digest of the signed library), Identifier (code signing identifier)
 * and SymbolPrefix = audio_device_ui. The host validates the declaration,
 * app, library digest, signer and ABI before calling into the library.
 *
 * Optional PreferredContentSize and MinimumContentSize are a pair of
 * dictionaries with integer Width and Height in AppKit content points.
 * Minimum <= preferred, width 280..1200, height 120..900. Equal heights
 * mean a fixed vertical size. Missing/invalid pairs use legacy geometry.
 * Optional ManagerContentSize opts into "presentation":"manager" updates:
 * Width is the minimum (280..1200), Height is fixed (120..900). The host
 * owns the title and margins. Handle repeated frame calls at varying widths.
 * For an independent failure emit {"op":"error","uid":uid,"message":text}
 * once per incident. Host update errors are already presented by the host.
 *
 * All functions including emit run on the AppKit main thread. Strings are
 * borrowed, NUL-terminated UTF-8 and must be copied before returning.
 * create receives a borrowed NSView*, a required stable Core Audio UID and
 * an opaque host token. Return an owned handle or NULL. Render only this
 * UID, including after a rename. Never switch to a replacement device.
 * Creating, framing or updating a view must not start recording or routing.
 *
 * frame uses logical points from the parent's top-left. Zero area hides it.
 * update receives an object with uid, provider_id, processor_id (string
 * or null if unbound), device (the matching row from provider.list or
 * null when unavailable), revision, busy, optional error and provider
 * snapshot fields. A generic edit emits {"op":"provider.update",
 * "provider":provider_id,"uid":uid,"revision":revision,"values":{...}}.
 * Only declared settings may change. Never emit on a missing device row.
 * The first update supplies the initial binding. Further updates may change
 * the binding. Never reuse a previous processor when processor_id is null.
 * For selectionProfile 2 the host supplies panel, display_id, revision and
 * owner_epoch for one UID. Emit {op:"provider.put",uid,display_id,owner_epoch,
 * expected_revision,payload} or use op "provider.rename" with name instead
 * of payload. Keep payload opaque and bound to the displayed response. The
 * host supplies the verified provider ID and declaration hash.
 * emit sends a flat JSON object with op and its arguments, only for explicit
 * user actions. The host validates allowed operations, UID and revision.
 * No synchronous result is returned. Completion arrives via update.
 * destroy removes the view, cancels all pending callbacks and releases the
 * handle. Do not emit during or after destroy or dereference the token.
 */
#ifdef __cplusplus
extern "C" {
#endif
typedef void (*AudioDeviceUIEmit)(void *ctx, const char *json);
void *audio_device_ui_create_v1(void *parent, const char *uid, AudioDeviceUIEmit emit, void *ctx);
void audio_device_ui_frame_v1(void *handle, double x, double y, double width, double height);
void audio_device_ui_update_v1(void *handle, const char *json);
void audio_device_ui_destroy_v1(void *handle);
#ifdef __cplusplus
}
#endif
#endif
