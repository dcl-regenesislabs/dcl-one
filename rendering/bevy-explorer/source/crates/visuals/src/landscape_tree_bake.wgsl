// Fragment stage of a tree or bush surface while it is baked into an impostor: instead of its
// lit colour it writes what the impostor stores, either its base colour, or its normal with its
// depth along the view in alpha. The bake's cameras see no light, fog or tone mapping.
#import bevy_pbr::{
    forward_io::{VertexOutput, FragmentOutput},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::alpha_discard,
}

// x: 0 writes the base colour, 1 the normal and the depth
@group(2) @binding(100) var<uniform> bake_output: vec4<f32>;

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    // every texture sample happens here, before any branch
    let pbr_input = pbr_input_from_standard_material(in, is_front);
    // cut out as the surface is
    let colour = alpha_discard(pbr_input.material, pbr_input.material.base_color);

    var out: FragmentOutput;
    if bake_output.x < 0.5 {
        out.color = vec4(colour.rgb, 1.0);
    } else {
        // the bake's camera is orthographic, with the model's sphere between its near and far
        // planes: the depth runs from 0 on the sphere's far side to 1 on its near side
        out.color = vec4(normalize(pbr_input.N) * 0.5 + 0.5, in.position.z);
    }
    return out;
}
