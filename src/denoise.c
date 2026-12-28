#include <stddef.h>
// Per-channel adapter. Initialization and disposal are control-thread only.
#include <math.h>
#include <specbleach_denoiser.h>

specbleach_denoiser *ar_denoise_create(unsigned frames, float db) {
    specbleach_denoiser *d = specbleach_denoiser_initialize(48000, frames / 48.f,
                                                           SPECBLEACH_INIT_LOW_LATENCY);
    if (!d) return NULL;
    SpecbleachDenoiserParameters p = specbleach_denoiser_get_default_parameters();
    p.adaptive_noise = true;
    p.transient_protection_enable = true;
    p.reduction_gain = p.tonal_reduction_gain = powf(10.f, -db / 20.f);
    if (specbleach_denoiser_get_latency(d) != frames ||
        !specbleach_denoiser_load_parameters(d, &p, sizeof(p))) {
        specbleach_denoiser_free(d);
        return NULL;
    }
    return d;
}
