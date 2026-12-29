#ifndef COPYFERRY_H
#define COPYFERRY_H

// The clipboard core, built from crates/ffi. All functions may be called from
// any thread. Strings are UTF-8 JSON and valid only during the call that
// delivers them. Requests and replies are those of crates/core/src/protocol.rs.
typedef void (*cf_text)(void *context, const char *json);

// Sets who hears about changes, as {"op":"changed"}. NULL for nobody. Called on
// any thread. The callback may send requests, but must not start or stop.
void cf_on_event(cf_text callback, void *context);

// Starts the core. Options: {"dir": path or null}. Calls `reply` once, before
// returning, with {"op":"done"} or {"op":"error","data":why}.
void cf_start(const char *options, cf_text reply, void *context);

// Answers one request. Calls `reply` once, before returning.
void cf_request(const char *request, cf_text reply, void *context);

// Stops the core and closes the history. Does nothing when it is not running.
void cf_stop(void);

#endif
