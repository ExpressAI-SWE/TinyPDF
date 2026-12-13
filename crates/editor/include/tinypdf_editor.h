#ifndef TINYPDF_EDITOR_H
#define TINYPDF_EDITOR_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define TINYPDF_EDITOR_ABI_VERSION 1u
#define TINYPDF_EDITOR_SELECTION 1u
#define TINYPDF_EDITOR_HISTORY 2u
#define TINYPDF_EDITOR_NO_SELECTION UINT32_MAX

enum {
    TINYPDF_EDITOR_OK = 0,
    TINYPDF_EDITOR_INVALID = -1,
    TINYPDF_EDITOR_PANICKED = -2
};

enum {
    TINYPDF_EDITOR_SELECT = 1,
    TINYPDF_EDITOR_UNDO = 2,
    TINYPDF_EDITOR_REDO = 3
};

enum {
    TINYPDF_EDITOR_UNKNOWN = 0,
    TINYPDF_EDITOR_TEXT = 1,
    TINYPDF_EDITOR_PATH = 2,
    TINYPDF_EDITOR_IMAGE = 3,
    TINYPDF_EDITOR_SHADING = 4,
    TINYPDF_EDITOR_FORM = 5
};

typedef struct {
    uint32_t index;
    uint32_t kind;
    uint32_t has_bounds;
    /* Left, bottom, right, top in PDF user space. Ignored if has_bounds is 0. */
    float bounds[4];
} tinypdf_editor_object;

uint32_t tinypdf_editor_abi(void);
uint32_t tinypdf_editor_capabilities(void);

/* Synchronous calls with valid, aligned, non-overlapping argument buffers.
 * Open copies the array. Indices increase in paint order and exclude
 * TINYPDF_EDITOR_NO_SELECTION. Objects may be NULL when count is zero.
 * Call from the creating thread, close once, then unload the library. */
int32_t tinypdf_editor_open(uint32_t page, const tinypdf_editor_object *objects,
                            uint32_t count, void **session);

/* SELECT accepts an index or NO_SELECTION. UNDO and REDO ignore index.
 * Both command and hit_test return an index or NO_SELECTION through output. */
int32_t tinypdf_editor_command(void *session, uint32_t command, uint32_t index,
                               uint32_t *output);
int32_t tinypdf_editor_hit_test(const void *session, float x, float y,
                                uint32_t *output);
int32_t tinypdf_editor_close(void *session);

#ifdef __cplusplus
}
#endif

#endif
