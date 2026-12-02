// A prop that takes a share of the view's ambient light: its key light, its own lights and its
// glow are as the standard material's.
#import bevy_pbr::{
    forward_io::{VertexOutput, FragmentOutput},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, apply_pbr_lighting, main_pass_post_lighting_processing},
}

struct LobbyProp {
    // the share of the ambient light kept, 0..1
    ambient: f32,
}

@group(2) @binding(100) var<uniform> prop: LobbyProp;

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr = pbr_input_from_standard_material(in, is_front);
    pbr.material.base_color = alpha_discard(pbr.material, pbr.material.base_color);
    pbr.diffuse_occlusion *= prop.ambient;
    pbr.specular_occlusion *= prop.ambient;
    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(pbr, apply_pbr_lighting(pbr));
    return out;
}
