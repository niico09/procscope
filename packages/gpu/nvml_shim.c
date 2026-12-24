/*
 * Minimal bridge to NVIDIA's NVML, which is only ever loaded with dlopen: nothing here links
 * against the driver, so the program starts normally on machines without it.
 *
 * Every function returns 0 or an NVML return code, or one of the negative PS_NVML_* codes when the
 * library or a symbol is missing. For those, ps_nvml_last_error returns the loader's message.
 *
 * Declarations follow nvml.h: https://docs.nvidia.com/deploy/nvml-api/index.html
 */
#include <dlfcn.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define PS_NVML_LOAD_FAILED (-1)
#define PS_NVML_SYMBOL_MISSING (-2)

/* nvmlProcessInfo_v2_t, the element type of the *_v3 process list functions. */
typedef struct {
    unsigned int pid;
    unsigned long long used_gpu_memory;
    unsigned int gpu_instance_id;
    unsigned int compute_instance_id;
} ps_nvml_process;
_Static_assert(sizeof(ps_nvml_process) == 24, "nvmlProcessInfo_v2_t layout");

/* nvmlProcessUtilizationSample_t */
typedef struct {
    unsigned int pid;
    unsigned long long timestamp;
    unsigned int sm_util;
    unsigned int mem_util;
    unsigned int enc_util;
    unsigned int dec_util;
} ps_nvml_utilization_sample;
_Static_assert(sizeof(ps_nvml_utilization_sample) == 32, "nvmlProcessUtilizationSample_t layout");

/* nvmlUtilization_t */
typedef struct {
    unsigned int gpu;
    unsigned int memory;
} ps_nvml_utilization;

/* nvmlMemory_t */
typedef struct {
    unsigned long long total;
    unsigned long long free;
    unsigned long long used;
} ps_nvml_memory;

typedef int (*init_fn)(void);
typedef int (*count_fn)(unsigned int *);
typedef int (*handle_fn)(unsigned int, void **);
typedef int (*utilization_fn)(void *, ps_nvml_utilization *);
typedef int (*memory_fn)(void *, ps_nvml_memory *);
typedef int (*processes_fn)(void *, unsigned int *, ps_nvml_process *);
typedef int (*samples_fn)(void *, ps_nvml_utilization_sample *, unsigned int *, unsigned long long);

static _Thread_local char last_error[512];

static void record_loader_error(void) {
    const char *message = dlerror();
    snprintf(last_error, sizeof last_error, "%s", message ? message : "unknown error");
}

static void *symbol(uint64_t library, const char *name) {
    dlerror();
    void *address = dlsym((void *)(uintptr_t)library, name);
    if (!address) record_loader_error();
    return address;
}

static unsigned int clamp_capacity(size_t capacity) {
    return capacity > UINT32_MAX ? UINT32_MAX : (unsigned int)capacity;
}

/* Copies the last loader message, truncated to size, and returns the number of bytes written. */
uint64_t ps_nvml_last_error(char *buffer, size_t size) {
    size_t length = strlen(last_error);
    if (length > size) length = size;
    if (length > 0) memcpy(buffer, last_error, length);
    return length;
}

/* Loads the library at path and initializes NVML. Nothing stays loaded on failure. */
int32_t ps_nvml_open(const char *path, uint64_t *library) {
    *library = 0;
    void *handle = dlopen(path, RTLD_LAZY | RTLD_LOCAL);
    if (!handle) {
        record_loader_error();
        return PS_NVML_LOAD_FAILED;
    }
    init_fn init = (init_fn)symbol((uint64_t)(uintptr_t)handle, "nvmlInit_v2");
    int code = init ? init() : PS_NVML_SYMBOL_MISSING;
    if (code != 0) {
        dlclose(handle);
        return code;
    }
    *library = (uint64_t)(uintptr_t)handle;
    return 0;
}

/* Shuts NVML down and unloads the library; a zero handle is a no-op. */
void ps_nvml_close(uint64_t library) {
    if (!library) return;
    init_fn shutdown = (init_fn)symbol(library, "nvmlShutdown");
    if (shutdown) shutdown();
    dlclose((void *)(uintptr_t)library);
}

int32_t ps_nvml_device_count(uint64_t library, uint32_t *count) {
    count_fn get = (count_fn)symbol(library, "nvmlDeviceGetCount_v2");
    return get ? get(count) : PS_NVML_SYMBOL_MISSING;
}

int32_t ps_nvml_device_by_index(uint64_t library, uint32_t index, uint64_t *device) {
    handle_fn get = (handle_fn)symbol(library, "nvmlDeviceGetHandleByIndex_v2");
    if (!get) return PS_NVML_SYMBOL_MISSING;
    void *handle = NULL;
    int code = get(index, &handle);
    *device = (uint64_t)(uintptr_t)handle;
    return code;
}

int32_t ps_nvml_utilization_gpu(uint64_t library, uint64_t device, uint32_t *gpu) {
    utilization_fn get = (utilization_fn)symbol(library, "nvmlDeviceGetUtilizationRates");
    if (!get) return PS_NVML_SYMBOL_MISSING;
    ps_nvml_utilization rates = {0};
    int code = get((void *)(uintptr_t)device, &rates);
    *gpu = rates.gpu;
    return code;
}

int32_t ps_nvml_memory_used(uint64_t library, uint64_t device, uint64_t *used) {
    memory_fn get = (memory_fn)symbol(library, "nvmlDeviceGetMemoryInfo");
    if (!get) return PS_NVML_SYMBOL_MISSING;
    ps_nvml_memory memory = {0};
    int code = get((void *)(uintptr_t)device, &memory);
    *used = memory.used;
    return code;
}

/*
 * Lists compute (compute != 0) or graphics processes into at most capacity rows. As in NVML, a
 * capacity that is too small returns NVML_ERROR_INSUFFICIENT_SIZE with the needed size in count.
 */
int32_t ps_nvml_processes(uint64_t library, uint64_t device, int32_t compute, ps_nvml_process *rows,
                          size_t capacity, uint32_t *count) {
    processes_fn get = (processes_fn)symbol(
        library, compute ? "nvmlDeviceGetComputeRunningProcesses_v3" : "nvmlDeviceGetGraphicsRunningProcesses_v3");
    if (!get) return PS_NVML_SYMBOL_MISSING;
    *count = clamp_capacity(capacity);
    return get((void *)(uintptr_t)device, count, capacity ? rows : NULL);
}

/* Lists utilization samples newer than last_seen, with the same capacity contract. */
int32_t ps_nvml_process_utilization(uint64_t library, uint64_t device, uint64_t last_seen,
                                    ps_nvml_utilization_sample *rows, size_t capacity, uint32_t *count) {
    samples_fn get = (samples_fn)symbol(library, "nvmlDeviceGetProcessUtilization");
    if (!get) return PS_NVML_SYMBOL_MISSING;
    *count = clamp_capacity(capacity);
    return get((void *)(uintptr_t)device, capacity ? rows : NULL, count, last_seen);
}
