//!HOOK MAIN
//!BIND HOOKED
//!DESC Lumen: mirror

vec4 hook() {
    return HOOKED_tex(vec2(1.0 - HOOKED_pos.x, HOOKED_pos.y));
}
