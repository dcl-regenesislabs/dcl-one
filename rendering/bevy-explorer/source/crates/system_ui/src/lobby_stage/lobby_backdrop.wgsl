// The backdrop picture, unlit and untouched, except where the window mask lets snow fall over
// the view outside. Zero snow strengths leave the picture as it is.
#import bevy_pbr::{
    forward_io::{VertexOutput, FragmentOutput},
    mesh_view_bindings::globals,
    view_transformations::position_world_to_view,
}

struct LobbyBackdrop {
    // linear rgb of the flake centres, their strength in alpha
    snow_color: vec4<f32>,
    // linear rgb of the glow around each flake, its strength in alpha
    snow_glow: vec4<f32>,
    // fall speed, tiling, the picture's width over its height, wind
    snow: vec4<f32>,
}

@group(2) @binding(0) var<uniform> backdrop: LobbyBackdrop;
@group(2) @binding(1) var picture_texture: texture_2d<f32>;
@group(2) @binding(2) var picture_sampler: sampler;
@group(2) @binding(3) var mask_texture: texture_2d<f32>;
@group(2) @binding(4) var mask_sampler: sampler;
@group(2) @binding(5) var snow_texture: texture_2d<f32>;
@group(2) @binding(6) var snow_sampler: sampler;

// One layer of the tiled snow (red is a flake's centre, green the glow around it), falling at
// `speed` picture heights a second and drifting with the wind. `uv` runs upwards. The sway changes
// slowly across the picture, so each flake moves whole; a scale above 1 gives smaller, farther
// flakes.
fn snow_layer(snow_uv: vec2<f32>, scale: f32, speed: f32, phase: f32) -> vec2<f32> {
    let t = globals.time;
    let tiling = backdrop.snow.y * scale;
    var uv = snow_uv * scale;
    // the distance travelled at a wind of 1 + 0.3 sin(0.35 t): gusts speed it up and slow it down
    let drift = t - (0.3 / 0.35) * cos(t * 0.35 + phase);
    uv.x -= drift * backdrop.snow.w * tiling;
    uv.x += sin(t * 0.5 + uv.y * 0.35 + phase) * 0.06;
    uv.y += t * speed * tiling;
    uv += vec2(phase);
    // the tile's rows run downwards
    return textureSampleLevel(snow_texture, snow_sampler, vec2(uv.x, 1.0 - uv.y), 0.0).rg;
}

@fragment
fn fragment(in: VertexOutput) -> FragmentOutput {
    var color = textureSample(picture_texture, picture_sampler, in.uv).rgb;

    if max(backdrop.snow_color.a, backdrop.snow_glow.a) > 0.0 {
        let mask = textureSampleLevel(mask_texture, mask_sampler, in.uv, 0.0).r;
        let up = vec2(in.uv.x * backdrop.snow.z, 1.0 - in.uv.y) * backdrop.snow.y;
        let far = snow_layer(up, 1.6, backdrop.snow.x * 0.6, 0.37) * 0.6;
        let near = snow_layer(up, 1.0, backdrop.snow.x, 0.0);
        let snow = saturate(far + near) * mask;
        // the glow tints what is behind the flake, then the centre lays its colour on top
        color = mix(color, backdrop.snow_glow.rgb, snow.y * backdrop.snow_glow.a);
        color = mix(color, backdrop.snow_color.rgb, snow.x * backdrop.snow_color.a);
    }

    var out: FragmentOutput;
    out.color = vec4(color, 1.0);
#ifdef TRANSPARENT_FOCUS_OUTPUT
    out.focus = vec4(-position_world_to_view(in.world_position.xyz).z, 1.0, 0.0, 1.0);
#endif
    return out;
}
