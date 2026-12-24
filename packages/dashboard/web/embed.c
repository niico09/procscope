/*
 * The files of the dashboard, compiled into the program that links this package.
 *
 * Blood 0.0.22 cannot embed a file, so C23 #embed does it. Blood tracks embedded files like
 * headers: it builds again when one changes, appears or disappears.
 *
 * embed/surface.wasm only exists while tools/build.sh runs. A build without it, or with a compiler
 * older than Clang 19, has no dashboard, and can never contain an outdated one.
 */
#include <stddef.h>
#include <string.h>

struct file {
    const char *path;
    const unsigned char *data;
    size_t size;
};

#ifdef __has_embed
#if __has_embed("embed/surface.wasm")
#define PS_WEB_EMBEDDED 1
#endif
#endif

#ifdef PS_WEB_EMBEDDED
static const unsigned char index_html[] = {
#embed "index.html"
};
static const unsigned char main_js[] = {
#embed "main.js"
};
static const unsigned char boot_js[] = {
#embed "boot.js"
};
static const unsigned char style_css[] = {
#embed "style.css"
};
static const unsigned char icon_svg[] = {
#embed "icon.svg"
};
static const unsigned char surface_wasm[] = {
#embed "embed/surface.wasm"
};
static const unsigned char host_js[] = {
#embed "vendor/blood-ui-web/host.js"
};
static const unsigned char abi_js[] = {
#embed "vendor/blood-ui-web/abi.js"
};
static const unsigned char editor_js[] = {
#embed "vendor/blood-ui-web/editor.js"
};
static const unsigned char render_js[] = {
#embed "vendor/blood-ui-web/render.js"
};
static const unsigned char window_js[] = {
#embed "vendor/blood-ui-web/window.js"
};
static const unsigned char trap_js[] = {
#embed "vendor/blood-ui-web/trap.js"
};
static const unsigned char ui_wgsl[] = {
#embed "vendor/blood-ui-web/ui.wgsl"
};
static const unsigned char vendor_license[] = {
#embed "vendor/blood-ui-web/LICENSE"
};

#define FILE_AT(path, data) {path, data, sizeof data}
static const struct file files[] = {
    FILE_AT("/index.html", index_html),
    FILE_AT("/main.js", main_js),
    FILE_AT("/boot.js", boot_js),
    FILE_AT("/style.css", style_css),
    FILE_AT("/icon.svg", icon_svg),
    FILE_AT("/surface.wasm", surface_wasm),
    FILE_AT("/vendor/blood-ui-web/host.js", host_js),
    FILE_AT("/vendor/blood-ui-web/abi.js", abi_js),
    FILE_AT("/vendor/blood-ui-web/editor.js", editor_js),
    FILE_AT("/vendor/blood-ui-web/render.js", render_js),
    FILE_AT("/vendor/blood-ui-web/window.js", window_js),
    FILE_AT("/vendor/blood-ui-web/trap.js", trap_js),
    FILE_AT("/vendor/blood-ui-web/ui.wgsl", ui_wgsl),
    FILE_AT("/vendor/blood-ui-web/LICENSE", vendor_license),
};
#define FILE_COUNT (sizeof files / sizeof files[0])
#else
static const struct file files[1];
#define FILE_COUNT 0
#endif

/* How many files are embedded: all of them or none. */
size_t ps_web_count(void) { return FILE_COUNT; }

/* Size in bytes of the file at `index`. Here and below, `index` must be below ps_web_count(). */
size_t ps_web_size(size_t index) { return files[index].size; }

/* URL path of the file at `index`. */
const char *ps_web_path(size_t index) { return files[index].path; }

/* Copies the content of the file at `index` into `out`, which must have room for all of it. */
void ps_web_copy(size_t index, unsigned char *out, size_t size) { memcpy(out, files[index].data, size); }
