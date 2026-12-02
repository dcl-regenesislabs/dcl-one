// Fragment stage of the landscape's tree and bush impostors. The impostor draws on the box of
// its model's bounds: it blends the three baked views nearest the camera's, each read where the
// view ray meets that view's surface, cuts the result out at half coverage, lights it like the
// model and writes the surface's own depth. Main pass only (no depth prepass, no shadows).
#import bevy_pbr::{
    forward_io::VertexOutput,
    mesh_bindings::mesh,
    mesh_functions,
    mesh_view_bindings::{lights, view},
    pbr_functions,
    pbr_types::{pbr_input_new, STANDARD_MATERIAL_FLAGS_FOG_ENABLED_BIT},
    view_transformations::position_world_to_clip,
}

#ifdef ENVIRONMENT_MAP
#import bevy_pbr::{ambient, clustered_forward::ClusterableObjectIndexRanges, environment_map, lighting}
#import "embedded://shaders/sky_envmap_lookup.wgsl"::{sky_envmap_input, sky_envmap_level, sky_envmap_light}

// the ambient light of the models (soft_shadows.wgsl): the sky envmaps are the only ambient
// light, and the sky reflections are levelled towards the flat ambient light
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

const CUTOFF: f32 = 0.5;

struct TreeImpostorData {
    // the views along a side of the grid, in x; in y, the radius of the sphere they frame over
    // the half diagonal of the box
    grid: vec4<f32>,
    // the centre of the model's bounds in the box's own space
    centre: vec4<f32>,
}

@group(2) @binding(0) var<uniform> impostor: TreeImpostorData;
// sRGB base colour premultiplied by coverage, and coverage
@group(2) @binding(1) var colour_texture: texture_2d<f32>;
@group(2) @binding(2) var atlas_sampler: sampler;
// the normal premultiplied by coverage (0.5 is none), and the depth along the view; its tiles
// may hold fewer texels than the colour's
@group(2) @binding(3) var normal_depth_texture: texture_2d<f32>;

struct ImpostorOutput {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

// Where a direction (upwards or level) falls on the grid, in cells: the grid folds the upper
// hemisphere into a square, the zenith at its centre and the horizon along its edges
// (impostor.rs has the same mapping).
fn grid_position(direction: vec3<f32>, grid: f32) -> vec2<f32> {
    let t = direction.xz / (abs(direction.x) + abs(direction.y) + abs(direction.z));
    return (vec2(t.x + t.y, t.x - t.y) * 0.5 + 0.5) * (grid - 1.0);
}

// The direction from the model to the camera of the view at a cell.
fn view_direction(cell: vec2<f32>, grid: f32) -> vec3<f32> {
    let e = cell / (grid - 1.0) * 2.0 - 1.0;
    let t = vec2(e.x + e.y, e.x - e.y) * 0.5;
    return normalize(vec3(t.x, 1.0 - abs(t.x) - abs(t.y), t.y));
}

// A view's tile in the atlas, read no nearer its edge than `margin`.
fn tile_uv(uv: vec2<f32>, cell: vec2<f32>, grid: f32, margin: f32) -> vec2<f32> {
    return (cell + clamp(uv, vec2(margin), vec2(1.0 - margin))) / grid;
}

// How an atlas is read: the mip whose texels are a pixel wide, down to tiles of 8 texels, and
// the margin that keeps a read half a texel of that mip off its tile's edge.
struct AtlasRead {
    lod: f32,
    margin: f32,
}

// `tile` is the texels along a tile's side, `pixel` a pixel's width in tiles.
fn atlas_read(tile: f32, pixel: f32) -> AtlasRead {
    var result: AtlasRead;
    result.lod = clamp(log2(pixel * tile), 0.0, log2(tile) - 3.0);
    result.margin = 0.5 * exp2(ceil(result.lod)) / tile;
    return result;
}

struct ViewSample {
    // base colour premultiplied by coverage, and coverage
    colour: vec4<f32>,
    // normal in the model's space, premultiplied by coverage
    normal: vec3<f32>,
    // depth along the view in radii from the centre, premultiplied by coverage
    depth: f32,
}

// What the view at `cell` shows along the ray from `origin` (both in the model's space, in
// metres from its centre).
fn sample_view(cell: vec2<f32>, grid: f32, origin: vec3<f32>, ray: vec3<f32>, radius: f32, colour_read: AtlasRead, normal_read: AtlasRead) -> ViewSample {
    let direction = view_direction(cell, grid);
    let hint = select(vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, -1.0), abs(direction.y) > 0.9999);
    let right = normalize(cross(hint, direction));
    let up = cross(direction, right);
    // the ray runs against the view's direction
    let towards = min(dot(ray, direction), -0.05);
    let height = dot(origin, direction);
    // where the ray meets the plane through the centre, which the view was taken onto
    let on_plane = origin + ray * (-height / towards);
    let plane_uv = vec2(dot(on_plane, right), -dot(on_plane, up)) / (2.0 * radius) + 0.5;
    let depth = textureSampleLevel(normal_depth_texture, atlas_sampler, tile_uv(plane_uv, cell, grid, normal_read.margin), normal_read.lod).a * 2.0 - 1.0;
    // then where it meets the plane at the depth the view holds there
    let on_surface = origin + ray * ((depth * radius - height) / towards);
    let uv = vec2(dot(on_surface, right), -dot(on_surface, up)) / (2.0 * radius) + 0.5;
    let colour = textureSampleLevel(colour_texture, atlas_sampler, tile_uv(uv, cell, grid, colour_read.margin), colour_read.lod);
    let normal_depth = textureSampleLevel(normal_depth_texture, atlas_sampler, tile_uv(uv, cell, grid, normal_read.margin), normal_read.lod);

    var out: ViewSample;
    if all(uv >= vec2(0.0)) && all(uv <= vec2(1.0)) {
        out.colour = colour;
        out.normal = normal_depth.rgb * 2.0 - 1.0;
        out.depth = (normal_depth.a * 2.0 - 1.0) * colour.a;
    }
    return out;
}

@fragment
fn fragment(in: VertexOutput) -> ImpostorOutput {
#ifdef VISIBILITY_RANGE_DITHER
    pbr_functions::visibility_range_dither(in.position, in.visibility_range_dither);
#endif

    // the box is the model's bounds: its turn and its size are the model's, and it stands at the
    // instance's origin, as the model does, so both fade over distances from one point
    let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
    let centre = (world_from_local * vec4(impostor.centre.xyz, 1.0)).xyz;
    let size = vec3(
        length(world_from_local[0].xyz),
        length(world_from_local[1].xyz),
        length(world_from_local[2].xyz),
    );
    let rotation = mat3x3(
        world_from_local[0].xyz / size.x,
        world_from_local[1].xyz / size.y,
        world_from_local[2].xyz / size.z,
    );
    // the views frame a sphere about the box's centre
    let radius = 0.5 * length(size) * impostor.grid.y;

    // into the model's space: `v * rotation` turns `v` back by the model's turn
#ifdef VIEW_PROJECTION_ORTHOGRAPHIC
    let world_ray = -normalize(view.world_from_view[2].xyz);
    let origin = (in.world_position.xyz - centre) * rotation;
    let ray = world_ray * rotation;
    let to_camera = -ray;
    // a pixel's width in metres
    let pixel = 2.0 / (view.clip_from_view[1][1] * view.viewport.w);
#else
    let world_ray = normalize(in.world_position.xyz - view.world_position);
    let origin = (view.world_position - centre) * rotation;
    let ray = world_ray * rotation;
    let to_camera = normalize(origin);
    let pixel = distance(in.world_position.xyz, view.world_position) * 2.0
        / (view.clip_from_view[1][1] * view.viewport.w);
#endif
    // the grid holds no view from below the horizon: hold the horizon's
    let level = normalize(vec3(to_camera.x, max(to_camera.y, 0.0), to_camera.z) + vec3(0.0, 1e-4, 0.0));

    // each atlas at the mip whose texels are a pixel wide
    let grid = impostor.grid.x;
    let pixel_in_tiles = pixel / (2.0 * radius);
    let colour_read = atlas_read(f32(textureDimensions(colour_texture).x) / grid, pixel_in_tiles);
    let normal_read = atlas_read(f32(textureDimensions(normal_depth_texture).x) / grid, pixel_in_tiles);

    // the three views around the camera's direction, and their shares
    let position = grid_position(level, grid);
    let cell = min(floor(position), vec2(grid - 2.0));
    let f = position - cell;
    let second = cell + select(vec2(0.0, 1.0), vec2(1.0, 0.0), f.x > f.y);
    let weights = vec3(1.0 - max(f.x, f.y), abs(f.x - f.y), min(f.x, f.y));
    let a = sample_view(cell, grid, origin, ray, radius, colour_read, normal_read);
    let b = sample_view(second, grid, origin, ray, radius, colour_read, normal_read);
    let c = sample_view(cell + 1.0, grid, origin, ray, radius, colour_read, normal_read);

    let colour = a.colour * weights.x + b.colour * weights.y + c.colour * weights.z;
    if colour.a < CUTOFF {
        discard;
    }
    let normal = a.normal * weights.x + b.normal * weights.y + c.normal * weights.z;
    let depth = (a.depth * weights.x + b.depth * weights.y + c.depth * weights.z) / colour.a;

    // the surface: where the ray meets the blended depth
    let on_surface = origin + ray * ((depth * radius - dot(origin, level)) / min(dot(ray, level), -0.05));
    let world_surface = centre + rotation * on_surface;
    let clip = position_world_to_clip(world_surface);

    var pbr_input = pbr_input_new();
    pbr_input.material.base_color = vec4(colour.rgb / colour.a, 1.0);
    pbr_input.material.perceptual_roughness = 1.0;
    pbr_input.frag_coord = in.position;
    pbr_input.world_position = vec4(world_surface, 1.0);
    pbr_input.N = rotation * normalize(normal + level * 1e-4);
    pbr_input.world_normal = pbr_input.N;
    pbr_input.is_orthographic = view.clip_from_view[3].w == 1.0;
    pbr_input.V = pbr_functions::calculate_view(pbr_input.world_position, pbr_input.is_orthographic);
    pbr_input.flags = mesh[in.instance_index].flags;

    var out: ImpostorOutput;
    out.color = pbr_functions::apply_pbr_lighting(pbr_input);
    pbr_input.material.flags |= STANDARD_MATERIAL_FLAGS_FOG_ENABLED_BIT;
    out.color = pbr_functions::main_pass_post_lighting_processing(pbr_input, out.color);
    out.depth = clip.z / clip.w;
    return out;
}
