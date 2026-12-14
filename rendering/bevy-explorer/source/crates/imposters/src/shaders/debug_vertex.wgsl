#import dcl_imposters::boimp_vertex;
#import boimp::shared::ImposterVertexOut;

#ifdef PREPASS_PIPELINE
    #import bevy_pbr::prepass_io::Vertex;

    @vertex
    fn vertex(in: Vertex) -> ImposterVertexOut {
        return boimp_vertex::vertex(in);
    }
#else
    #import bevy_pbr::forward_io::Vertex;
    #import bevy_pbr::mesh_functions::get_tag;

    struct DebugVertexOut {
        @builtin(position) position: vec4<f32>,
        @location(0) world_position: vec3<f32>,
        @location(1) base_world_position: vec3<f32>,
        @location(2) inverse_rotation_0c: vec3<f32>,
        @location(3) inverse_rotation_1c: vec3<f32>,
        @location(4) inverse_rotation_2c: vec3<f32>,
        @location(5) content_half_extent: vec3<f32>,
        @location(6) @interpolate(flat) tag: u32,
        // boimp's, for an extension's fragment stage (the landscape impostors') to dither by
#ifdef VISIBILITY_RANGE_DITHER
        @location(7) @interpolate(flat) visibility_range_dither: i32,
#endif
    }

    @vertex
    fn vertex(in: Vertex) -> DebugVertexOut {
        let out = boimp_vertex::vertex(in);
        var debug: DebugVertexOut;
        debug.position = out.position;
        debug.world_position = out.world_position;
        debug.base_world_position = out.base_world_position;
        debug.inverse_rotation_0c = out.inverse_rotation_0c;
        debug.inverse_rotation_1c = out.inverse_rotation_1c;
        debug.inverse_rotation_2c = out.inverse_rotation_2c;
        debug.content_half_extent = out.content_half_extent;
        debug.tag = get_tag(in.instance_index);
#ifdef VISIBILITY_RANGE_DITHER
        debug.visibility_range_dither = out.visibility_range_dither;
#endif
        return debug;
    }
#endif
