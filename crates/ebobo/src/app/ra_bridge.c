/* Keep rcheevos structs (including platform-dependent time_t) on the C side.
 * Rust receives borrowed strings only during these synchronous callbacks. */
#include "rc_client.h"
#include "rc_consoles.h"
#include "rc_hash.h"

extern uint32_t ebobo_ra_read(void*, uint32_t, uint8_t*, uint32_t);
extern void ebobo_ra_post(void*, const char*, rc_client_server_callback_t, void*);
extern void ebobo_ra_notify(void*, int, const char*, uint32_t, uint32_t);

/* Corresponds to ebobo_ra_notify in ra_native.rs. */
enum { LOGIN_OK, LOGIN_FAILED, LOADED, UNKNOWN_GAME, LOAD_FAILED,
       UNLOCKED, SERVER_ERROR, DISCONNECTED, RECONNECTED };

static uint32_t read_memory(uint32_t address, uint8_t* buffer, uint32_t size, rc_client_t* client)
{
    return ebobo_ra_read(rc_client_get_userdata(client), address, buffer, size);
}

static void post(const rc_api_request_t* request, rc_client_server_callback_t callback,
                 void* data, rc_client_t* client)
{
    /* All runtime methods use the same URL-encoded POST endpoint. Rust fixes
     * the destination to HTTPS and never follows a redirect with credentials. */
    ebobo_ra_post(rc_client_get_userdata(client), request->post_data, callback, data);
}

static void event(const rc_client_event_t* ev, rc_client_t* client)
{
    void* ctx = rc_client_get_userdata(client);
    switch (ev->type) {
        case RC_CLIENT_EVENT_ACHIEVEMENT_TRIGGERED:
            ebobo_ra_notify(ctx, UNLOCKED, ev->achievement->title, ev->achievement->points, 0);
            break;
        case RC_CLIENT_EVENT_SERVER_ERROR:
            ebobo_ra_notify(ctx, SERVER_ERROR, NULL, 0, 0);
            break;
        case RC_CLIENT_EVENT_DISCONNECTED:
            ebobo_ra_notify(ctx, DISCONNECTED, NULL, 0, 0);
            break;
        case RC_CLIENT_EVENT_RECONNECTED:
            ebobo_ra_notify(ctx, RECONNECTED, NULL, 0, 0);
            break;
    }
}

rc_client_t* ebobo_ra_create(void* ctx)
{
    rc_client_t* client = rc_client_create(read_memory, post);
    if (client) {
        rc_client_set_userdata(client, ctx);
        rc_client_set_hardcore_enabled(client, 0);
        rc_client_set_event_handler(client, event);
    }
    return client;
}

static void logged_in(int result, const char* message, rc_client_t* client, void* ctx)
{
    (void)message;
    (void)client;
    ebobo_ra_notify(ctx, result == RC_OK ? LOGIN_OK : LOGIN_FAILED, NULL, 0, 0);
}

void ebobo_ra_login(rc_client_t* client, const char* user, const char* password)
{
    rc_client_begin_login_with_password(client, user, password, logged_in, rc_client_get_userdata(client));
}

/* Finish hashing before returning to Rust so a pending login or load never
 * needs to keep the cartridge bytes alive. */
int ebobo_ra_hash(char hash[33], int nes, const uint8_t* data, size_t size)
{
    rc_hash_iterator_t it;
    int ok;
    rc_hash_initialize_iterator(&it, nes ? "game.nes" : "game.md", data, size);
    ok = rc_hash_generate(hash, nes ? RC_CONSOLE_NINTENDO : RC_CONSOLE_MEGA_DRIVE, &it);
    rc_hash_destroy_iterator(&it);
    return ok;
}

static void loaded(int result, const char* message, rc_client_t* client, void* ctx)
{
    (void)message;
    if (result == RC_OK) {
        rc_client_user_game_summary_t summary;
        rc_client_get_user_game_summary(client, &summary);
        ebobo_ra_notify(ctx, LOADED, rc_client_get_game_info(client)->title,
                        summary.num_unlocked_achievements, summary.num_core_achievements);
    } else if (result != RC_ABORTED) {
        ebobo_ra_notify(ctx, result == RC_NO_GAME_LOADED ? UNKNOWN_GAME : LOAD_FAILED, NULL, 0, 0);
    }
}

void ebobo_ra_load(rc_client_t* client, const char* hash)
{
    rc_client_begin_load_game(client, hash, loaded, rc_client_get_userdata(client));
}

void ebobo_ra_respond(rc_client_server_callback_t callback, void* data, const char* body,
                      size_t size, int status)
{
    rc_api_server_response_t response = { body, size, status };
    callback(&response, data);
}
