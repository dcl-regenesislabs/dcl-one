// The landscape impostors' fragment stage: boimp's surface, dithered over the impostor's
// visibility range as its model dithers out over its own, lit at the baked surface as the trees'
// surfaces are (soft_shadows.wgsl: the softened sun shadows and the sky's ambient light), and
// focused by depth of field at the baked surface's depth. The overrides are repeated here because
// an override only takes effect from the shader being built.
#import bevy_pbr::{
    forward_io::FragmentOutput,
    mesh_types::MESH_FLAGS_SHADOW_RECEIVER_BIT,
    mesh_view_bindings::{lights, view},
    pbr_functions,
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing},
    pbr_types::STANDARD_MATERIAL_FLAGS_FOG_ENABLED_BIT,
    shadows,
    view_transformations::position_world_to_view,
}
#import boimp::{shared::ImposterVertexOut, fragment::imposter_surface}
#import "embedded://shaders/shadow_softening.wgsl"::soften_directional_shadow

override fn shadows::fetch_directional_shadow(light_id: u32, frag_position: vec4<f32>, surface_normal: vec3<f32>, view_z: f32) -> f32 {
    let base = shadows::fetch_directional_shadow(light_id, frag_position, surface_normal, view_z);
    // the far bound of the last cascade is the shadow distance for this light
    let light = &lights.directional_lights[light_id];
    let far = (*light).cascades[max((*light).num_cascades, 1u) - 1u].far_bound;
    let to_frag = frag_position.xyz - view.world_position;
    return soften_directional_shadow(base, far, dot(to_frag, to_frag));
}

#ifdef ENVIRONMENT_MAP
#import bevy_pbr::{ambient, clustered_forward::ClusterableObjectIndexRanges, environment_map, lighting}
#import "embedded://shaders/sky_envmap_lookup.wgsl"::{sky_envmap_input, sky_envmap_level, sky_envmap_light}

// the sky envmaps are the only ambient light (see soft_shadows.wgsl)
override fn environment_map::compute_radiances(input: lighting::LayerLightingInput, clusterable_object_index_ranges: ptr<function, ClusterableObjectIndexRanges>, world_position: vec3<f32>, found_diffuse_indirect: bool) -> environment_map::EnvironmentMapRadiances {
    let upper = sky_envmap_input(input);
    let radiances = environment_map::compute_radiances(upper, clusterable_object_index_ranges, world_position, found_diffuse_indirect);
    return sky_envmap_level(radiances, input, upper, lights.ambient_color);
}

override fn environment_map::environment_map_light(input: ptr<function, lighting::LightingInput>, clusterable_object_index_ranges: ptr<function, ClusterableObjectIndexRanges>, found_diffuse_indirect: bool) -> environment_map::EnvironmentMapLight {
    return sky_envmap_light(input, clusterable_object_index_ranges, found_diffuse_indirect);
}

override fn ambient::ambient_light(world_position: vec4<f32>, world_normal: vec3<f32>, V: vec3<f32>, NdotV: f32, diffuse_color: vec3<f32>, specular_color: vec3<f32>, perceptual_roughness: f32, occlusion: vec3<f32>) -> vec3<f32> {
    return vec3(0.0);
}
#endif

@fragment
fn fragment(in: ImposterVertexOut) -> FragmentOutput {
#ifdef VISIBILITY_RANGE_DITHER
    pbr_functions::visibility_range_dither(in.position, in.visibility_range_dither);
#endif
    let surface = imposter_surface(in);
    var pbr_input = surface.pbr_input;
    pbr_input.material.flags |= STANDARD_MATERIAL_FLAGS_FOG_ENABLED_BIT;
    // boimp's surface carries no mesh flags: the impostors receive the sun's shadows as their
    // models do, looked up (and their cascade chosen) at the baked surface, not the box
    pbr_input.flags |= MESH_FLAGS_SHADOW_RECEIVER_BIT;
    pbr_input.world_position = vec4<f32>(surface.world_position, 1.0);
    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(pbr_input, apply_pbr_lighting(pbr_input));
#ifdef TRANSPARENT_FOCUS_OUTPUT
    // depth of field: the view depth of the baked surface, not of the box it is drawn on, by
    // coverage, as bevy's own fragment stage writes it
    out.focus = vec4<f32>(-position_world_to_view(surface.world_position).z, 1.0, 0.0, out.color.a);
#endif
    return out;
}
