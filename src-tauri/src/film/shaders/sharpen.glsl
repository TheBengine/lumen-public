//!PARAM lumen_sharpen
//!DESC How much detail is lifted
//!TYPE DYNAMIC float
//!MINIMUM 0.0
//!MAXIMUM 1.0
0.0

//!HOOK MAIN
//!BIND HOOKED
//!DESC Lumen: sharpen

// An unsharp mask that never goes past the darkest or brightest neighbour by more than a little:
// edges gain contrast without the white halos of a plain unsharp mask.
vec4 hook() {
    vec4 mid = HOOKED_texOff(vec2(0.0));
    vec3 n = HOOKED_texOff(vec2(0.0, -1.0)).rgb;
    vec3 s = HOOKED_texOff(vec2(0.0, 1.0)).rgb;
    vec3 w = HOOKED_texOff(vec2(-1.0, 0.0)).rgb;
    vec3 e = HOOKED_texOff(vec2(1.0, 0.0)).rgb;
    vec3 nw = HOOKED_texOff(vec2(-1.0, -1.0)).rgb;
    vec3 ne = HOOKED_texOff(vec2(1.0, -1.0)).rgb;
    vec3 sw = HOOKED_texOff(vec2(-1.0, 1.0)).rgb;
    vec3 se = HOOKED_texOff(vec2(1.0, 1.0)).rgb;
    vec3 blur = (mid.rgb * 4.0 + (n + s + w + e) * 2.0 + nw + ne + sw + se) / 16.0;
    vec3 lo = min(mid.rgb, min(min(n, s), min(w, e)));
    vec3 hi = max(mid.rgb, max(max(n, s), max(w, e)));
    vec3 room = (hi - lo) * 0.25 * lumen_sharpen;
    vec3 sharp = mid.rgb + (mid.rgb - blur) * 2.5 * lumen_sharpen;
    return vec4(clamp(sharp, lo - room, hi + room), mid.a);
}
