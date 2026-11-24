//! Parts of cannon-es, the physics library scenes carry, done here in place of the scene's
//! own copy of them (`cannon` on the native core; `rewrite-library/lib/cannon.ts` is what
//! calls it, from a method the rewrite replaced: `scene_rewrite/src/carried.rs`).
//!
//! The library's objects stay the scene's and stay where the truth is: each function here
//! reads what it needs of them, does what the method it stands for does, and writes the
//! result where that method writes it. It has to be the same result: the same numbers by the
//! same arithmetic in the same order, and what it adds to a list in the order the method
//! adds it, since what the library does next depends on both. Where a function is not sure
//! of what it was handed (a field that is not a number, a list that is not an array) it
//! changes nothing and says so, and the scene's own method runs.

use rquickjs::{Atom, Ctx, Object, Result, Value};

use crate::places::{self, Kind, Raw};

// `Body.STATIC` and `Body.SLEEPING`
const STATIC: i32 = 2;
const SLEEPING: f64 = 2.0;

extern "C" {
    // the interpreter's own, which is what `**` in a scene's script is worked out with
    fn pow(base: f64, exponent: f64) -> f64;
}

/// `x ** 2` as the interpreter works it out.
fn squared(x: f64) -> f64 {
    unsafe { pow(x, std::hint::black_box(2.0)) }
}

/// A number as `&` takes it.
fn int32(number: f64) -> i32 {
    if number as i32 as f64 == number {
        return number as i32;
    }
    if !number.is_finite() {
        return 0;
    }
    number.trunc().rem_euclid(4294967296.0) as u32 as i32
}

/// What the broadphase reads of a body.
struct Body {
    position: [f64; 3],
    radius: f64,
    group: i32,
    mask: i32,
    // static or asleep: two such are never a pair
    still: bool,
}

struct Names<'js> {
    // a body and a vector, by where their fields are kept: a body's are its position, bounding
    // radius, filter group, filter mask, type and sleep state
    kept: Kind<'js, 6>,
    vector: Kind<'js, 3>,
    position: Atom<'js>,
    x: Atom<'js>,
    y: Atom<'js>,
    z: Atom<'js>,
    radius: Atom<'js>,
    group: Atom<'js>,
    mask: Atom<'js>,
    kind: Atom<'js>,
    sleep_state: Atom<'js>,
}

impl<'js> Names<'js> {
    fn new(ctx: &Ctx<'js>) -> Result<Self> {
        let atom = |name| Atom::from_str(ctx.clone(), name);
        Ok(Self {
            kept: Kind::new(
                ctx,
                [
                    "position",
                    "boundingRadius",
                    "collisionFilterGroup",
                    "collisionFilterMask",
                    "type",
                    "sleepState",
                ],
            ),
            vector: Kind::new(ctx, ["x", "y", "z"]),
            position: atom("position")?,
            x: atom("x")?,
            y: atom("y")?,
            z: atom("z")?,
            radius: atom("boundingRadius")?,
            group: atom("collisionFilterGroup")?,
            mask: atom("collisionFilterMask")?,
            kind: atom("type")?,
            sleep_state: atom("sleepState")?,
        })
    }
}

/// A field that is a number, and nothing for one that is anything else.
fn number<'js>(of: &Object<'js>, name: &Atom<'js>) -> Result<Option<f64>> {
    Ok(of.get::<_, Value>(name.clone())?.as_number())
}

/// A body whose fields are all ones it keeps as ordinary ones of its own.
fn kept_body(names: &Names, body: Raw) -> Option<Body> {
    let (kept, vector) = (&names.kept, &names.vector);
    let position = kept.value(body, 0)?;
    Some(Body {
        position: [
            vector.number(position, 0)?,
            vector.number(position, 1)?,
            vector.number(position, 2)?,
        ],
        radius: kept.number(body, 1)?,
        group: int32(kept.number(body, 2)?),
        mask: int32(kept.number(body, 3)?),
        still: int32(kept.number(body, 4)?) & STATIC != 0 || kept.number(body, 5)? == SLEEPING,
    })
}

fn body<'js>(names: &Names<'js>, value: &Value<'js>) -> Result<Option<Body>> {
    if let Some(kept) = kept_body(names, value.as_raw()) {
        return Ok(Some(kept));
    }
    let Some(body) = value.as_object() else {
        return Ok(None);
    };
    let position: Value = body.get(names.position.clone())?;
    let Some(position) = position.as_object() else {
        return Ok(None);
    };
    let (Some(x), Some(y), Some(z)) = (
        number(position, &names.x)?,
        number(position, &names.y)?,
        number(position, &names.z)?,
    ) else {
        return Ok(None);
    };
    let (Some(radius), Some(group), Some(mask), Some(kind), Some(sleep_state)) = (
        number(body, &names.radius)?,
        number(body, &names.group)?,
        number(body, &names.mask)?,
        number(body, &names.kind)?,
        number(body, &names.sleep_state)?,
    ) else {
        return Ok(None);
    };
    Ok(Some(Body {
        position: [x, y, z],
        radius,
        group: int32(group),
        mask: int32(mask),
        still: int32(kind) & STATIC != 0 || sleep_state == SLEEPING,
    }))
}

/// `SAPBroadphase.collisionPairs`, for a broadphase that tests bounding spheres, once its
/// list is sorted: the pairs of `bodies` that may touch, added to `first` and `second`.
/// Answers false, with nothing added, where it cannot be sure it does as the method does.
///
/// As the method does, with `Broadphase.needBroadphaseCollision`, `SAPBroadphase.checkBounds`
/// and `Broadphase.doBoundingSphereBroadphase` done in place: for each body, every body after
/// it in the list, leaving out a pair whose filters do not meet or that are both still,
/// until one starts past where the first ends on the axis.
fn sweep<'js>(
    ctx: Ctx<'js>,
    bodies: Value<'js>,
    axis: Value<'js>,
    first: Value<'js>,
    second: Value<'js>,
) -> Result<bool> {
    let (Some(list), Some(first), Some(second)) =
        (bodies.as_array(), first.as_array(), second.as_array())
    else {
        return Ok(false);
    };
    let axis = match axis.as_number() {
        Some(0.0) => 0,
        Some(1.0) => 1,
        Some(2.0) => 2,
        _ => return Ok(false),
    };
    let names = Names::new(&ctx)?;
    let count = list.len();
    let mut values = Vec::with_capacity(count);
    let mut read = Vec::with_capacity(count);
    for index in 0..count {
        let value: Value = list.get(index)?;
        let Some(body) = body(&names, &value)? else {
            return Ok(false);
        };
        values.push(value);
        read.push(body);
    }

    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (i, a) in read.iter().enumerate() {
        let end = a.position[axis] + a.radius;
        for (j, b) in read.iter().enumerate().skip(i + 1) {
            if a.group & b.mask == 0 || b.group & a.mask == 0 || (a.still && b.still) {
                continue;
            }
            // (written as the method has it: a start that is not a number ends the row too)
            let starts_before = b.position[axis] - b.radius < end;
            if !starts_before {
                break;
            }
            let x = b.position[0] - a.position[0];
            let y = b.position[1] - a.position[1];
            let z = b.position[2] - a.position[2];
            if x * x + y * y + z * z < squared(a.radius + b.radius) {
                pairs.push((i, j));
            }
        }
    }

    let (mut at_first, mut at_second) = (first.len(), second.len());
    for (i, j) in pairs {
        first.set(at_first, values[i].clone())?;
        second.set(at_second, values[j].clone())?;
        at_first += 1;
        at_second += 1;
    }
    Ok(true)
}

type Vector = [f64; 3];
/// What the search for an axis reads of a hull: its vertices, the axes it is tested along,
/// whether those are ones it names, and its edges.
type Searched = (Vec<Vector>, Vec<Vector>, bool, Vec<Vector>);

fn sub(a: Vector, b: Vector) -> Vector {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: Vector, b: Vector) -> Vector {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn dot(a: Vector, b: Vector) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `Vec3.scale`: the number is on the left.
fn scaled(by: f64, a: Vector) -> Vector {
    [by * a[0], by * a[1], by * a[2]]
}

/// `Vec3.normalize`.
fn normalized(a: Vector) -> Vector {
    let length = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if length > 0.0 {
        let inverse = 1.0 / length;
        [a[0] * inverse, a[1] * inverse, a[2] * inverse]
    } else {
        [0.0; 3]
    }
}

/// `a.distanceTo(p)`.
fn distance(a: Vector, p: Vector) -> f64 {
    ((p[0] - a[0]) * (p[0] - a[0]) + (p[1] - a[1]) * (p[1] - a[1]) + (p[2] - a[2]) * (p[2] - a[2]))
        .sqrt()
}

/// `Quaternion.vmult`, of a quaternion as `[x, y, z, w]`.
fn turned(q: [f64; 4], v: Vector) -> Vector {
    let [x, y, z] = v;
    let [qx, qy, qz, qw] = q;
    let ix = qw * x + qy * z - qz * y;
    let iy = qw * y + qz * x - qx * z;
    let iz = qw * z + qx * y - qy * x;
    let iw = -qx * x - qy * y - qz * z;
    [
        ix * qw + iw * -qx + iy * -qz - iz * -qy,
        iy * qw + iw * -qy + iz * -qx - ix * -qz,
        iz * qw + iw * -qz + ix * -qy - iy * -qx,
    ]
}

/// `Ray.pointInTriangle`.
fn in_triangle(p: Vector, a: Vector, b: Vector, c: Vector) -> bool {
    let (v0, v1, v2) = (sub(c, a), sub(b, a), sub(p, a));
    let dot00 = dot(v0, v0);
    let dot01 = dot(v0, v1);
    let dot02 = dot(v0, v2);
    let dot11 = dot(v1, v1);
    let dot12 = dot(v1, v2);
    let u = dot11 * dot02 - dot01 * dot12;
    if u < 0.0 || u.is_nan() {
        return false;
    }
    let v = dot00 * dot12 - dot01 * dot02;
    v >= 0.0 && u + v < dot00 * dot11 - dot01 * dot01
}

/// A node of a mesh's octree: its box, and where its triangles and its children are in the
/// tree's lists.
struct Node {
    lower: Vector,
    upper: Vector,
    data: (usize, usize),
    children: (usize, usize),
}

/// A mesh's octree as it was when it was first asked of.
#[derive(Default)]
struct Tree {
    nodes: Vec<Node>,
    data: Vec<f64>,
    children: Vec<usize>,
}

/// The most nodes read of one tree: past that the tree is the scene's own to ask.
const MOST_NODES: usize = 1 << 20;

thread_local! {
    // every tree read so far: a mesh's tree is made once, and is never let go of here
    static TREES: std::cell::RefCell<Vec<Tree>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn vector<'js>(ctx: &Ctx<'js>, kept: &Kind<'js, 3>, of: &Value<'js>) -> Result<Option<Vector>> {
    let raw = of.as_raw();
    if let (Some(x), Some(y), Some(z)) = (
        kept.number(raw, 0),
        kept.number(raw, 1),
        kept.number(raw, 2),
    ) {
        return Ok(Some([x, y, z]));
    }
    let Some(of) = of.as_object() else {
        return Ok(None);
    };
    let atom = |name| Atom::from_str(ctx.clone(), name);
    let (Some(x), Some(y), Some(z)) = (
        number(of, &atom("x")?)?,
        number(of, &atom("y")?)?,
        number(of, &atom("z")?)?,
    ) else {
        return Ok(None);
    };
    Ok(Some([x, y, z]))
}

fn field<'js>(of: &Value<'js>, name: &str) -> Result<Value<'js>> {
    match of.as_object() {
        Some(of) => of.get(name),
        None => Ok(Value::new_undefined(of.ctx().clone())),
    }
}

/// Read a mesh's octree, and answer the number it is asked of by from then on: -1 for one
/// that is not what the library builds.
fn tree<'js>(ctx: Ctx<'js>, root: Value<'js>) -> Result<i32> {
    let kept = Kind::new(&ctx, ["x", "y", "z"]);
    let mut tree = Tree::default();
    // the nodes still to read, each with where it is to go among the nodes
    let mut waiting = vec![(root, 0usize)];
    tree.nodes.push(Node {
        lower: [0.0; 3],
        upper: [0.0; 3],
        data: (0, 0),
        children: (0, 0),
    });
    while let Some((node, at)) = waiting.pop() {
        let aabb = field(&node, "aabb")?;
        let (Some(lower), Some(upper)) = (
            vector(&ctx, &kept, &field(&aabb, "lowerBound")?)?,
            vector(&ctx, &kept, &field(&aabb, "upperBound")?)?,
        ) else {
            return Ok(-1);
        };
        let (data, children) = (field(&node, "data")?, field(&node, "children")?);
        let (Some(data), Some(children)) = (data.as_array(), children.as_array()) else {
            return Ok(-1);
        };
        let from = tree.data.len();
        for index in 0..data.len() {
            let Some(triangle) = data.get::<Value>(index)?.as_number() else {
                return Ok(-1);
            };
            tree.data.push(triangle);
        }
        let first = tree.children.len();
        for index in 0..children.len() {
            let child = tree.nodes.len();
            if child >= MOST_NODES {
                return Ok(-1);
            }
            tree.nodes.push(Node {
                lower: [0.0; 3],
                upper: [0.0; 3],
                data: (0, 0),
                children: (0, 0),
            });
            tree.children.push(child);
            waiting.push((children.get::<Value>(index)?, child));
        }
        tree.nodes[at] = Node {
            lower,
            upper,
            data: (from, tree.data.len()),
            children: (first, tree.children.len()),
        };
    }
    Ok(TREES.with(|trees| {
        let mut trees = trees.borrow_mut();
        trees.push(tree);
        trees.len() as i32 - 1
    }))
}

/// `AABB.overlaps`, of a node's box and the box asked about.
fn overlaps(node: &Node, lower: Vector, upper: Vector) -> bool {
    (0..3).all(|axis| {
        let (l1, u1, l2, u2) = (node.lower[axis], node.upper[axis], lower[axis], upper[axis]);
        (l2 <= u1 && u1 <= u2) || (l1 <= u2 && u2 <= u1)
    })
}

/// A typed array's numbers, each read as the script reads it: nothing where there is none.
struct Numbers<'a> {
    bytes: &'a [u8],
    width: usize,
    read: fn(&[u8]) -> f64,
}

impl Numbers<'_> {
    fn get(&self, index: f64) -> Option<f64> {
        if !(index >= 0.0 && index.fract() == 0.0 && index < 4294967295.0) {
            return None;
        }
        let from = (index as usize).checked_mul(self.width)?;
        self.bytes
            .get(from..from + self.width)
            .map(|bytes| (self.read)(bytes))
    }
}

/// `Narrowphase.sphereTrimesh`, when it is asked for contacts and its list of triangles is
/// empty: the contacts between a sphere and a mesh, each as nine numbers (the contact's
/// `ni`, `ri` and `rj`), in the order the method makes them. Nothing where it cannot be sure
/// it does as the method does. `tree` is what `tree` answered for the mesh's octree.
///
/// As the method does, with what it calls done in place: the sphere's centre is brought
/// into the mesh's frame, the octree is asked for the triangles near it
/// (`Trimesh.getTrianglesInAABB`, `OctreeNode.aabbQuery`, which goes through every node), and
/// those are gone through three times, for their corners, their edges and their faces.
///
/// `given` is the method's sphere, mesh, the sphere's place, the mesh's place and turn, and
/// the two bodies.
fn mesh<'js>(
    ctx: Ctx<'js>,
    tree: i32,
    given: rquickjs::function::Rest<Value<'js>>,
) -> Result<Option<Vec<f64>>> {
    let kept = Kind::new(&ctx, ["x", "y", "z"]);
    use rquickjs::TypedArray;
    let [sphere, trimesh, sphere_at, trimesh_at, trimesh_turn, sphere_body, trimesh_body] =
        &given.0[..]
    else {
        return Ok(None);
    };
    let Some(radius) = field(sphere, "radius")?.as_number() else {
        return Ok(None);
    };
    let (
        Some(sphere_at),
        Some(trimesh_at),
        Some(turn),
        Some(sphere_body),
        Some(trimesh_body),
        Some(scale),
    ) = (
        vector(&ctx, &kept, sphere_at)?,
        vector(&ctx, &kept, trimesh_at)?,
        vector(&ctx, &kept, trimesh_turn)?,
        vector(&ctx, &kept, &field(sphere_body, "position")?)?,
        vector(&ctx, &kept, &field(trimesh_body, "position")?)?,
        vector(&ctx, &kept, &field(trimesh, "scale")?)?,
    )
    else {
        return Ok(None);
    };
    let Some(w) = field(trimesh_turn, "w")?.as_number() else {
        return Ok(None);
    };
    let turn = [turn[0], turn[1], turn[2], w];
    let (Ok(vertices), Ok(indices), Ok(normals)) = (
        TypedArray::<f32>::from_value(field(trimesh, "vertices")?),
        TypedArray::<i16>::from_value(field(trimesh, "indices")?),
        TypedArray::<f32>::from_value(field(trimesh, "normals")?),
    ) else {
        return Ok(None);
    };
    // no JavaScript runs while these are read: nothing below calls into the script
    let float = |bytes: &[u8]| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64;
    let short = |bytes: &[u8]| i16::from_le_bytes([bytes[0], bytes[1]]) as f64;
    let (Some(vertices), Some(indices), Some(normals)) = (
        unsafe { vertices.as_bytes() },
        unsafe { indices.as_bytes() },
        unsafe { normals.as_bytes() },
    ) else {
        return Ok(None);
    };
    let vertices = Numbers {
        bytes: vertices,
        width: 4,
        read: float,
    };
    let indices = Numbers {
        bytes: indices,
        width: 2,
        read: short,
    };
    let normals = Numbers {
        bytes: normals,
        width: 4,
        read: float,
    };
    // what is not there is `undefined` to the script, and not a number once it is used
    let or_none = |number: Option<f64>| number.unwrap_or(f64::NAN);
    // `Trimesh.getVertex`, of what `indices` has at a place
    let vertex = |place: f64| -> Vector {
        let first = or_none(indices.get(place)) * 3.0;
        [
            or_none(vertices.get(first)) * scale[0],
            or_none(vertices.get(first + 1.0)) * scale[1],
            or_none(vertices.get(first + 2.0)) * scale[2],
        ]
    };

    // `Transform.pointToLocalFrame`
    let local = turned(
        [-turn[0], -turn[1], -turn[2], turn[3]],
        sub(sphere_at, trimesh_at),
    );
    // `Transform.pointToWorldFrame`
    let to_world = |point: Vector| add(turned(turn, point), trimesh_at);

    let lower = [
        (local[0] - radius) / scale[0],
        (local[1] - radius) / scale[1],
        (local[2] - radius) / scale[2],
    ];
    let upper = [
        (local[0] + radius) / scale[0],
        (local[1] + radius) / scale[1],
        (local[2] + radius) / scale[2],
    ];
    let triangles = TREES.with(|trees| {
        let trees = trees.borrow();
        let tree = trees.get(usize::try_from(tree).ok()?)?;
        let mut triangles = Vec::new();
        let mut queue = vec![0usize];
        while let Some(at) = queue.pop() {
            let node = &tree.nodes[at];
            if overlaps(node, lower, upper) {
                triangles.extend_from_slice(&tree.data[node.data.0..node.data.1]);
            }
            queue.extend_from_slice(&tree.children[node.children.0..node.children.1]);
        }
        Some(triangles)
    });
    let Some(triangles) = triangles else {
        return Ok(None);
    };

    let mut contacts = Vec::new();
    let mut contact = |ni: Vector, ri: Vector, rj: Vector| {
        contacts.extend_from_slice(&ni);
        contacts.extend_from_slice(&ri);
        contacts.extend_from_slice(&rj);
    };

    // corners
    let radius_squared = radius * radius;
    for triangle in &triangles {
        for corner in 0..3 {
            let v = vertex(triangle * 3.0 + corner as f64);
            let apart = sub(v, local);
            if dot(apart, apart) <= radius_squared {
                let v = to_world(v);
                let ni = normalized(sub(v, sphere_at));
                let ri = sub(add(scaled(radius, ni), sphere_at), sphere_body);
                contact(ni, ri, sub(v, trimesh_body));
            }
        }
    }

    // edges
    for triangle in &triangles {
        for corner in 0..3 {
            let a = vertex(triangle * 3.0 + corner as f64);
            let b = vertex(triangle * 3.0 + ((corner + 1) % 3) as f64);
            let edge = sub(b, a);
            let along_from_b = dot(sub(local, b), edge);
            let along_from_a = dot(sub(local, a), edge);
            if along_from_a > 0.0 && along_from_b < 0.0 {
                let unit = normalized(edge);
                let along = dot(sub(local, a), unit);
                let nearest = add(scaled(along, unit), a);
                if distance(nearest, local) < radius {
                    let ni = normalized(sub(nearest, local));
                    let ri = sub(add(scaled(radius, ni), sphere_at), sphere_body);
                    let rj = sub(to_world(nearest), trimesh_body);
                    contact(turned(turn, ni), turned(turn, ri), rj);
                }
            }
        }
    }

    // faces
    for triangle in &triangles {
        let first = triangle * 3.0;
        let (a, b, c) = (vertex(first), vertex(first + 1.0), vertex(first + 2.0));
        let normal = [
            or_none(normals.get(first)),
            or_none(normals.get(first + 1.0)),
            or_none(normals.get(first + 2.0)),
        ];
        let above = dot(sub(local, a), normal);
        let on_plane = sub(local, scaled(above, normal));
        let away = distance(on_plane, local);
        if in_triangle(on_plane, a, b, c) && away < radius {
            let ni = normalized(sub(on_plane, local));
            let ri = sub(add(scaled(radius, ni), sphere_at), sphere_body);
            let rj = sub(to_world(on_plane), trimesh_body);
            contact(turned(turn, ni), turned(turn, ri), rj);
        }
    }
    Ok(Some(contacts))
}

/// What the solver reads of a body, and the two vectors of it every pass adds to.
struct Solved<'js> {
    inverse_mass: f64,
    // `invInertiaWorldSolve`, a row after a row
    inverse_inertia: [f64; 9],
    // `vlambda` and `wlambda`: the objects, what they held, and what they hold now
    held: [Object<'js>; 2],
    was: [Vector; 2],
    now: [Vector; 2],
}

/// What the solver reads of an equation.
struct Row {
    bodies: (usize, usize),
    // the spatial and the rotational part of its first body's jacobian, then its second's
    jacobian: [Vector; 4],
    b: f64,
    inverse_c: f64,
    eps: f64,
    least: f64,
    most: f64,
    lambda: f64,
}

struct SolveNames<'js> {
    ctx: Ctx<'js>,
    // by where their fields are kept: an equation (its two bodies, its two jacobian elements,
    // `eps`, `minForce`, `maxForce`, `multiplier`), its two methods, a jacobian element, a
    // body (`invMassSolve`, `invInertiaWorldSolve`, `vlambda`, `wlambda`), a matrix, a vector
    equation: Kind<'js, 8>,
    methods: Kind<'js, 2>,
    element: Kind<'js, 2>,
    body: Kind<'js, 4>,
    matrix: Kind<'js, 1>,
    kept: Kind<'js, 3>,
    first: Atom<'js>,
    second: Atom<'js>,
    jacobians: [Atom<'js>; 2],
    parts: [Atom<'js>; 2],
    axes: [Atom<'js>; 3],
    eps: Atom<'js>,
    least: Atom<'js>,
    most: Atom<'js>,
    asks: Atom<'js>,
    adds: Atom<'js>,
    inverse_mass: Atom<'js>,
    inverse_inertia: Atom<'js>,
    elements: Atom<'js>,
    held: [Atom<'js>; 2],
    multiplier: Atom<'js>,
}

impl<'js> SolveNames<'js> {
    fn new(ctx: &Ctx<'js>) -> Result<Self> {
        let atom = |name| Atom::from_str(ctx.clone(), name);
        Ok(Self {
            ctx: ctx.clone(),
            equation: Kind::new(
                ctx,
                [
                    "bi",
                    "bj",
                    "jacobianElementA",
                    "jacobianElementB",
                    "eps",
                    "minForce",
                    "maxForce",
                    "multiplier",
                ],
            ),
            methods: Kind::new(ctx, ["computeGWlambda", "addToWlambda"]),
            element: Kind::new(ctx, ["spatial", "rotational"]),
            body: Kind::new(
                ctx,
                ["invMassSolve", "invInertiaWorldSolve", "vlambda", "wlambda"],
            ),
            matrix: Kind::new(ctx, ["elements"]),
            kept: Kind::new(ctx, ["x", "y", "z"]),
            first: atom("bi")?,
            second: atom("bj")?,
            jacobians: [atom("jacobianElementA")?, atom("jacobianElementB")?],
            parts: [atom("spatial")?, atom("rotational")?],
            axes: [atom("x")?, atom("y")?, atom("z")?],
            eps: atom("eps")?,
            least: atom("minForce")?,
            most: atom("maxForce")?,
            asks: atom("computeGWlambda")?,
            adds: atom("addToWlambda")?,
            inverse_mass: atom("invMassSolve")?,
            inverse_inertia: atom("invInertiaWorldSolve")?,
            elements: atom("elements")?,
            held: [atom("vlambda")?, atom("wlambda")?],
            multiplier: atom("multiplier")?,
        })
    }

    /// A field that is an object, and nothing for one that is anything else.
    fn object(of: &Object<'js>, name: &Atom<'js>) -> Result<Option<Object<'js>>> {
        Ok(of.get::<_, Value>(name.clone())?.into_object())
    }

    fn vector(&self, of: &Object<'js>) -> Result<Option<Vector>> {
        let (Some(x), Some(y), Some(z)) = (
            number(of, &self.axes[0])?,
            number(of, &self.axes[1])?,
            number(of, &self.axes[2])?,
        ) else {
            return Ok(None);
        };
        Ok(Some([x, y, z]))
    }

    /// A vector whose three numbers are fields it keeps as ordinary ones of its own.
    fn kept_vector(&self, of: Raw) -> Option<Vector> {
        let kept = &self.kept;
        Some([
            kept.number(of, 0)?,
            kept.number(of, 1)?,
            kept.number(of, 2)?,
        ])
    }

    /// A body whose fields, and theirs, are all kept as ordinary ones of their own.
    fn kept_solved(&self, body: Raw) -> Option<Solved<'js>> {
        let inverse_mass = self.body.number(body, 0)?;
        let elements = self.matrix.value(self.body.value(body, 1)?, 0)?;
        let mut inverse_inertia = [0.0; 9];
        for (at, element) in inverse_inertia.iter_mut().enumerate() {
            *element = places::entry_number(elements, at)?;
        }
        let (linear, angular) = (self.body.value(body, 2)?, self.body.value(body, 3)?);
        let was = [self.kept_vector(linear)?, self.kept_vector(angular)?];
        let held = [linear, angular].map(|vector| places::held(&self.ctx, vector).into_object());
        let [Some(linear), Some(angular)] = held else {
            return None;
        };
        Some(Solved {
            inverse_mass,
            inverse_inertia,
            held: [linear, angular],
            was,
            now: was,
        })
    }

    /// Whether an equation's method of one of the two names is this one.
    fn is(&self, equation: &Object<'js>, which: usize, told: &Value<'js>) -> Result<bool> {
        if let Some(found) = self.methods.inherited(equation.as_raw(), which) {
            return Ok(found == told.as_raw());
        }
        let name = [&self.asks, &self.adds][which];
        Ok(equation.get::<_, Value>(name.clone())? == *told)
    }

    fn solved(&self, body: &Object<'js>) -> Result<Option<Solved<'js>>> {
        if let Some(kept) = self.kept_solved(body.as_raw()) {
            return Ok(Some(kept));
        }
        let Some(inverse_mass) = number(body, &self.inverse_mass)? else {
            return Ok(None);
        };
        let Some(matrix) = Self::object(body, &self.inverse_inertia)? else {
            return Ok(None);
        };
        let Some(elements) = Self::object(&matrix, &self.elements)? else {
            return Ok(None);
        };
        let mut inverse_inertia = [0.0; 9];
        for (at, element) in inverse_inertia.iter_mut().enumerate() {
            let Some(number) = elements.get::<_, Value>(at as u32)?.as_number() else {
                return Ok(None);
            };
            *element = number;
        }
        let (Some(linear), Some(angular)) = (
            Self::object(body, &self.held[0])?,
            Self::object(body, &self.held[1])?,
        ) else {
            return Ok(None);
        };
        let (Some(linear_was), Some(angular_was)) = (self.vector(&linear)?, self.vector(&angular)?)
        else {
            return Ok(None);
        };
        Ok(Some(Solved {
            inverse_mass,
            inverse_inertia,
            held: [linear, angular],
            was: [linear_was, angular_was],
            now: [linear_was, angular_was],
        }))
    }
}

/// `Mat3.vmult`, of a matrix a row after a row.
fn through(e: &[f64; 9], v: Vector) -> Vector {
    let [x, y, z] = v;
    [
        e[0] * x + e[1] * y + e[2] * z,
        e[3] * x + e[4] * y + e[5] * z,
        e[6] * x + e[7] * y + e[8] * z,
    ]
}

/// `a.addScaledVector(by, v, a)`.
fn add_scaled(a: &mut Vector, by: f64, v: Vector) {
    a[0] += by * v[0];
    a[1] += by * v[1];
    a[2] += by * v[2];
}

/// The passes of `GSSolver.solve` over its equations, once each equation's right-hand side
/// and inverse denominator are worked out and every body's `vlambda` and `wlambda` are set
/// to nothing: what the method does from there until it adds the result to the velocities,
/// and the multiplier it sets on each equation at its end. Answers the number of passes the
/// method would answer, or -1 with nothing changed where it cannot be sure it does as the
/// method does.
///
/// `Equation.computeGWlambda` and `Equation.addToWlambda` are done in place, with
/// `JacobianElement.multiplyVectors`, `Vec3.dot`, `Vec3.addScaledVector` and `Mat3.vmult`:
/// every equation has to have those two as its own (`asks` and `adds` are the library's).
///
/// `given` is the equations, the lists of their right-hand sides, inverse denominators and
/// multipliers so far, how many passes at most, the square of the tolerance, one over the
/// step, and the two methods.
fn solve<'js>(ctx: Ctx<'js>, given: rquickjs::function::Rest<Value<'js>>) -> Result<i32> {
    let [equations, bs, inverse_cs, lambdas, passes, tolerance, inverse_step, asks, adds] =
        &given.0[..]
    else {
        return Ok(-1);
    };
    let (Some(equations), Some(bs), Some(inverse_cs), Some(lambdas)) = (
        equations.as_array(),
        bs.as_array(),
        inverse_cs.as_array(),
        lambdas.as_array(),
    ) else {
        return Ok(-1);
    };
    let (Some(passes), Some(tolerance), Some(inverse_step)) = (
        passes.as_number(),
        tolerance.as_number(),
        inverse_step.as_number(),
    ) else {
        return Ok(-1);
    };
    // (the method counts up until it is at the number: one it never comes to is left to it)
    if !(passes >= 0.0
        && passes.fract() == 0.0
        && passes <= i32::MAX as f64
        && asks.is_function()
        && adds.is_function())
    {
        return Ok(-1);
    }
    let passes = passes as i32;
    let names = SolveNames::new(&ctx)?;

    let count = equations.len();
    let mut objects = Vec::with_capacity(count);
    let mut rows = Vec::with_capacity(count);
    let mut bodies: Vec<Solved> = Vec::new();
    let mut places: std::collections::HashMap<Value, usize> = std::collections::HashMap::new();
    for index in 0..count {
        let Some(equation) = equations.get::<Value>(index)?.into_object() else {
            return Ok(-1);
        };
        if !names.is(&equation, 0, asks)? || !names.is(&equation, 1, adds)? {
            return Ok(-1);
        }
        let kept = equation.as_raw();
        let mut of = [0, 0];
        for (which, name) in [&names.first, &names.second].into_iter().enumerate() {
            let body: Value = match names.equation.value(kept, which) {
                Some(body) => places::held(&ctx, body),
                None => equation.get(name.clone())?,
            };
            of[which] = match places.get(&body) {
                Some(place) => *place,
                None => {
                    let Some(read) = body.as_object().map(|body| names.solved(body)) else {
                        return Ok(-1);
                    };
                    let Some(read) = read? else {
                        return Ok(-1);
                    };
                    bodies.push(read);
                    places.insert(body, bodies.len() - 1);
                    bodies.len() - 1
                }
            };
        }
        let mut jacobian = [[0.0; 3]; 4];
        for (which, name) in names.jacobians.iter().enumerate() {
            let element = names.equation.value(kept, 2 + which);
            let both = element.and_then(|element| {
                Some([
                    names.kept_vector(names.element.value(element, 0)?)?,
                    names.kept_vector(names.element.value(element, 1)?)?,
                ])
            });
            if let Some(both) = both {
                jacobian[which * 2] = both[0];
                jacobian[which * 2 + 1] = both[1];
                continue;
            }
            let Some(element) = SolveNames::object(&equation, name)? else {
                return Ok(-1);
            };
            for (part, name) in names.parts.iter().enumerate() {
                let Some(vector) = SolveNames::object(&element, name)? else {
                    return Ok(-1);
                };
                let Some(vector) = names.vector(&vector)? else {
                    return Ok(-1);
                };
                jacobian[which * 2 + part] = vector;
            }
        }
        let listed = |list: &rquickjs::Array<'js>| match places::entry_number(list.as_raw(), index)
        {
            Some(number) => Ok(Some(number)),
            None => list.get::<Value>(index).map(|entry| entry.as_number()),
        };
        let field = |which: usize, name: &Atom<'js>| match names.equation.number(kept, which) {
            Some(number) => Ok(Some(number)),
            None => number(&equation, name),
        };
        let (Some(b), Some(inverse_c), Some(eps), Some(least), Some(most)) = (
            listed(bs)?,
            listed(inverse_cs)?,
            field(4, &names.eps)?,
            field(5, &names.least)?,
            field(6, &names.most)?,
        ) else {
            return Ok(-1);
        };
        rows.push(Row {
            bodies: (of[0], of[1]),
            jacobian,
            b,
            inverse_c,
            eps,
            least,
            most,
            lambda: 0.0,
        });
        objects.push(equation);
    }

    let mut pass = 0;
    while pass != passes {
        let mut total = 0.0;
        for row in &mut rows {
            let (i, j) = row.bodies;
            let [spatial_i, rotational_i, spatial_j, rotational_j] = row.jacobian;
            // `computeGWlambda`
            let moving = (dot(bodies[i].now[0], spatial_i) + dot(bodies[i].now[1], rotational_i))
                + (dot(bodies[j].now[0], spatial_j) + dot(bodies[j].now[1], rotational_j));
            let mut delta = row.inverse_c * (row.b - moving - row.eps * row.lambda);
            if row.lambda + delta < row.least {
                delta = row.least - row.lambda;
            } else if row.lambda + delta > row.most {
                delta = row.most - row.lambda;
            }
            row.lambda += delta;
            total += if delta > 0.0 { delta } else { -delta };
            // `addToWlambda`
            let by = bodies[i].inverse_mass * delta;
            add_scaled(&mut bodies[i].now[0], by, spatial_i);
            let by = bodies[j].inverse_mass * delta;
            add_scaled(&mut bodies[j].now[0], by, spatial_j);
            let turning = through(&bodies[i].inverse_inertia, rotational_i);
            add_scaled(&mut bodies[i].now[1], delta, turning);
            let turning = through(&bodies[j].inverse_inertia, rotational_j);
            add_scaled(&mut bodies[j].now[1], delta, turning);
        }
        if total * total < tolerance {
            break;
        }
        pass += 1;
    }

    for body in &bodies {
        for which in 0..2 {
            for axis in 0..3 {
                let now = body.now[which][axis];
                if now.to_bits() != body.was[which][axis].to_bits()
                    && !names.kept.put(body.held[which].as_raw(), axis, now)
                {
                    body.held[which].set(names.axes[axis].clone(), now)?;
                }
            }
        }
    }
    // (from the last, as the method goes: an equation that is in the list twice keeps what
    // its first place came to)
    for (index, (row, equation)) in rows.iter().zip(&objects).enumerate().rev() {
        if !places::put_entry(lambdas.as_raw(), index, row.lambda) {
            lambdas.set(index, row.lambda)?;
        }
        if !names
            .equation
            .put(equation.as_raw(), 7, row.lambda * inverse_step)
        {
            equation.set(names.multiplier.clone(), row.lambda * inverse_step)?;
        }
    }
    Ok(pass)
}

// `Body.KINEMATIC`
const KINEMATIC: f64 = 4.0;

/// `a.cross(b)`.
fn crossed(a: Vector, b: Vector) -> Vector {
    let ([x, y, z], [vx, vy, vz]) = (a, b);
    [y * vz - z * vy, z * vx - x * vz, x * vy - y * vx]
}

/// `a.negate()`.
fn negated(a: Vector) -> Vector {
    [-a[0], -a[1], -a[2]]
}

/// Spreads the number that is an object's own over a table's places.
#[derive(Default)]
struct Spread(u64);

impl std::hash::Hasher for Spread {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(self.0 ^ u64::from(*byte));
        }
    }

    fn write_u64(&mut self, number: u64) {
        let spread = number.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = spread ^ (spread >> 32);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// What an object is to a solve that is done whole.
#[derive(Clone, Copy)]
enum Part {
    /// read, as whatever it is read as
    Read,
    /// written to, as one thing
    Written,
    /// written to as a body, which this is the number of among those the solve reads
    Body(usize),
}

/// What each object a whole solve reads or writes is to it. The solve is worked out from
/// what everything held before any of it was written, which comes to what the method comes
/// to, writing as it goes, only where nothing it writes is also something else to it: so an
/// object is written to as one thing, and is not read as another.
struct Parts(std::collections::HashMap<u64, Part, std::hash::BuildHasherDefault<Spread>>);

impl Parts {
    /// Takes an object as one that is written to: nothing where it is anything already.
    fn written(&mut self, object: Raw, part: Part) -> Option<()> {
        self.0
            .insert(places::which(object), part)
            .is_none()
            .then_some(())
    }

    /// Takes an object as one that is read: nothing where it is one that is written to.
    fn read(&mut self, object: Raw) -> Option<()> {
        match self.0.entry(places::which(object)).or_insert(Part::Read) {
            Part::Read => Some(()),
            _ => None,
        }
    }

    /// Which body of the world an object is: nothing for what is not one.
    fn body(&self, object: Raw) -> Option<usize> {
        match self.0.get(&places::which(object)) {
            Some(Part::Body(at)) => Some(*at),
            _ => None,
        }
    }
}

/// A vector a whole solve writes to: the object, what it held, and what it is to hold.
#[derive(Clone, Copy)]
struct Kept {
    of: Raw,
    was: Vector,
    now: Vector,
}

/// What a whole solve reads and writes of a body.
struct Moved {
    of: Raw,
    // an equation is between it and another, and the world's list does not have it: the
    // method does nothing to it but read it as it stands and add to its `vlambda` and
    // `wlambda`
    outside: bool,
    // `invMassSolve`: what it held, and what `updateSolveMassProperties` sets it to
    mass: (f64, f64),
    // `invInertiaSolve`
    inertia: Kept,
    // `invInertiaWorldSolve.elements`: the list, what it held, and what it is to hold
    turning_of: Raw,
    turning_was: [f64; 9],
    turning: [f64; 9],
    // `vlambda`, `wlambda`, `velocity` and `angularVelocity`
    held: [Kept; 4],
    // `linearFactor` and `angularFactor`
    factors: [Vector; 2],
    // `position`, `force` and `torque`, of a body that an equation is between: the method
    // reads them of no other
    pushed: Option<[Vector; 3]>,
}

/// What a whole solve reads and writes of an equation.
struct Asked {
    of: Raw,
    // the spatial and the rotational part of its first body's jacobian, then its second's
    jacobian: [Kept; 4],
    // `multiplier`, as it was
    multiplier: f64,
    row: Row,
}

struct WholeNames<'js> {
    // by where their fields are kept. A body: `sleepState`, `type`, `invMass`,
    // `invMassSolve`, `invInertia`, `invInertiaSolve`, `invInertiaWorld`,
    // `invInertiaWorldSolve`, `vlambda`, `wlambda`, `velocity`, `angularVelocity`,
    // `linearFactor`, `angularFactor`, `position`, `force`, `torque`
    body: Kind<'js, 17>,
    renews: Kind<'js, 1>,
    // an equation: `bi`, `bj`, `jacobianElementA`, `jacobianElementB`, `a`, `b`, `eps`,
    // `minForce`, `maxForce`, `multiplier`
    equation: Kind<'js, 10>,
    // its methods: `computeB`, then those every equation has to have as the library's
    methods: Kind<'js, 7>,
    // what a contact has besides (`ri`, `rj`, `ni`, `restitution`), and a friction (`ri`,
    // `rj`, `t`)
    contact: Kind<'js, 4>,
    friction: Kind<'js, 3>,
    element: Kind<'js, 2>,
    matrix: Kind<'js, 1>,
    vector: Kind<'js, 3>,
}

impl<'js> WholeNames<'js> {
    fn new(ctx: &Ctx<'js>) -> Self {
        Self {
            body: Kind::new(
                ctx,
                [
                    "sleepState",
                    "type",
                    "invMass",
                    "invMassSolve",
                    "invInertia",
                    "invInertiaSolve",
                    "invInertiaWorld",
                    "invInertiaWorldSolve",
                    "vlambda",
                    "wlambda",
                    "velocity",
                    "angularVelocity",
                    "linearFactor",
                    "angularFactor",
                    "position",
                    "force",
                    "torque",
                ],
            ),
            renews: Kind::new(ctx, ["updateSolveMassProperties"]),
            equation: Kind::new(
                ctx,
                [
                    "bi",
                    "bj",
                    "jacobianElementA",
                    "jacobianElementB",
                    "a",
                    "b",
                    "eps",
                    "minForce",
                    "maxForce",
                    "multiplier",
                ],
            ),
            methods: Kind::new(
                ctx,
                [
                    "computeB",
                    "computeC",
                    "computeGiMf",
                    "computeGW",
                    "computeGiMGt",
                    "computeGWlambda",
                    "addToWlambda",
                ],
            ),
            contact: Kind::new(ctx, ["ri", "rj", "ni", "restitution"]),
            friction: Kind::new(ctx, ["ri", "rj", "t"]),
            element: Kind::new(ctx, ["spatial", "rotational"]),
            matrix: Kind::new(ctx, ["elements"]),
            vector: Kind::new(ctx, ["x", "y", "z"]),
        }
    }

    fn vector(&self, of: Raw) -> Option<Vector> {
        let kept = &self.vector;
        Some([
            kept.number(of, 0)?,
            kept.number(of, 1)?,
            kept.number(of, 2)?,
        ])
    }

    /// A vector that is only read.
    fn read(&self, parts: &mut Parts, of: Raw) -> Option<Vector> {
        parts.read(of)?;
        self.vector(of)
    }

    /// A vector that is written to.
    fn kept(&self, parts: &mut Parts, of: Raw) -> Option<Kept> {
        parts.written(of, Part::Written)?;
        let was = self.vector(of)?;
        Some(Kept { of, was, now: was })
    }

    /// A body an equation is between that the world's list does not have (a solver handed a
    /// part of a world at a time is not handed the bodies of it that never move). Its solve
    /// mass and inertia are read as they stand, and so are its `vlambda` and `wlambda`,
    /// which the passes add to; its velocities are only read.
    fn outside(&self, parts: &mut Parts, of: Raw) -> Option<Moved> {
        let body = &self.body;
        let mass = body.number(of, 3)?;
        let (turning_of, turning) = self.nine(body.value(of, 7)?)?;
        parts.read(turning_of)?;
        let mut read = |field: usize| {
            let of = body.value(of, field)?;
            let was = self.read(parts, of)?;
            Some(Kept { of, was, now: was })
        };
        let (linear, angular) = (read(10)?, read(11)?);
        let held = [
            self.kept(parts, body.value(of, 8)?)?,
            self.kept(parts, body.value(of, 9)?)?,
            linear,
            angular,
        ];
        Some(Moved {
            of,
            outside: true,
            mass: (mass, mass),
            // (never written: it holds what it held)
            inertia: Kept {
                of,
                was: [0.0; 3],
                now: [0.0; 3],
            },
            turning_of,
            turning_was: turning,
            turning,
            held,
            factors: [[0.0; 3]; 2],
            pushed: None,
        })
    }

    /// The nine numbers of a matrix, a row after a row, and the list they are in.
    fn nine(&self, matrix: Raw) -> Option<(Raw, [f64; 9])> {
        let elements = self.matrix.value(matrix, 0)?;
        if places::listed(elements)? != 9 {
            return None;
        }
        let mut all = [0.0; 9];
        for (at, element) in all.iter_mut().enumerate() {
            *element = places::entry_number(elements, at)?;
        }
        Some((elements, all))
    }
}

/// What a whole solve works from: every body of the world, then those its equations are
/// between that the world's list does not have, and every equation with its
/// right-hand side and inverse denominator worked out, as `updateSolveMassProperties`,
/// `ContactEquation.computeB` or `FrictionEquation.computeB`, and `Equation.computeC` work
/// them out. Nothing is written, and no code of the scene's is run: nothing is answered
/// where it cannot be sure that the method, from here, does as `whole` does.
///
/// `methods` is `Body.updateSolveMassProperties`, the two `computeB`s, and what every
/// equation has to have of `Equation`'s: `computeC`, `computeGiMf`, `computeGW`,
/// `computeGiMGt`, `computeGWlambda` and `addToWlambda`.
fn asked<'js>(
    names: &WholeNames<'js>,
    bodies: Raw,
    equations: Raw,
    step: f64,
    methods: &[Value<'js>; 9],
) -> Option<(Vec<Moved>, Vec<Asked>)> {
    // (a few objects that were found to have the library's methods: one made as one of them
    // was has them too)
    const KNOWN: usize = 8;
    let (body_count, count) = (places::listed(bodies)?, places::listed(equations)?);

    // which of the two kinds each equation is: before anything else is read, as a world
    // that has an equation of another kind is soonest found out by it
    let mut known: Vec<(Raw, bool)> = Vec::new();
    let mut contacts = Vec::with_capacity(count);
    for at in 0..count {
        let equation = places::entry(equations, at)?;
        let like = known
            .iter()
            .find(|(like, _)| places::alike(*like, equation));
        let contact = match like {
            Some((_, contact)) => *contact,
            None => {
                for (which, told) in methods[3..].iter().enumerate() {
                    if names.methods.inherited(equation, which + 1)? != told.as_raw() {
                        return None;
                    }
                }
                let works_out = names.methods.inherited(equation, 0)?;
                let contact = works_out == methods[1].as_raw();
                if !contact && works_out != methods[2].as_raw() {
                    return None;
                }
                if known.len() < KNOWN {
                    known.push((equation, contact));
                }
                contact
            }
        };
        contacts.push(contact);
    }

    let mut parts = Parts(std::collections::HashMap::with_capacity_and_hasher(
        body_count * 14 + count * 8 + 2,
        Default::default(),
    ));
    parts.read(bodies)?;
    parts.read(equations)?;

    let mut renewed: Vec<Raw> = Vec::new();
    let mut all = Vec::with_capacity(body_count);
    for at in 0..body_count {
        let of = places::entry(bodies, at)?;
        if !renewed.iter().any(|like| places::alike(*like, of)) {
            if names.renews.inherited(of, 0)? != methods[0].as_raw() {
                return None;
            }
            if renewed.len() < KNOWN {
                renewed.push(of);
            }
        }
        parts.written(of, Part::Body(at))?;
        let body = &names.body;
        // `updateSolveMassProperties`
        let still = body.number(of, 0)? == SLEEPING || body.number(of, 1)? == KINEMATIC;
        let mass_was = body.number(of, 3)?;
        let inertia = names.kept(&mut parts, body.value(of, 5)?)?;
        let (turning_of, turning_was) = names.nine(body.value(of, 7)?)?;
        parts.written(turning_of, Part::Written)?;
        let (mass, inertia_now, turning) = if still {
            (0.0, [0.0; 3], [0.0; 9])
        } else {
            let (from, world) = names.nine(body.value(of, 6)?)?;
            parts.read(from)?;
            (
                body.number(of, 2)?,
                names.read(&mut parts, body.value(of, 4)?)?,
                world,
            )
        };
        let mut kept = |which: usize| names.kept(&mut parts, body.value(of, 8 + which)?);
        let mut held = [kept(0)?, kept(1)?, kept(2)?, kept(3)?];
        // (the method sets `vlambda` and `wlambda` to nothing before its passes)
        held[0].now = [0.0; 3];
        held[1].now = [0.0; 3];
        all.push(Moved {
            of,
            outside: false,
            mass: (mass_was, mass),
            inertia: Kept {
                now: inertia_now,
                ..inertia
            },
            turning_of,
            turning_was,
            turning,
            held,
            factors: [
                names.read(&mut parts, body.value(of, 12)?)?,
                names.read(&mut parts, body.value(of, 13)?)?,
            ],
            pushed: None,
        });
    }

    let mut rows = Vec::with_capacity(count);
    for (at, contact) in contacts.into_iter().enumerate() {
        let of = places::entry(equations, at)?;
        parts.written(of, Part::Written)?;
        let equation = &names.equation;
        let mut between = [0; 2];
        for (which, place) in between.iter_mut().enumerate() {
            let met = equation.value(of, which)?;
            let body = match parts.body(met) {
                Some(body) => body,
                None => {
                    parts.written(met, Part::Body(all.len()))?;
                    all.push(names.outside(&mut parts, met)?);
                    all.len() - 1
                }
            };
            if all[body].pushed.is_none() {
                let of = all[body].of;
                let mut read = |field: usize| names.read(&mut parts, names.body.value(of, field)?);
                all[body].pushed = Some([read(14)?, read(15)?, read(16)?]);
            }
            *place = body;
        }
        let (i, j) = (between[0], between[1]);
        let elements = [equation.value(of, 2)?, equation.value(of, 3)?];
        let mut kept = |which: usize| {
            let part = names.element.value(elements[which / 2], which % 2)?;
            names.kept(&mut parts, part)
        };
        let mut jacobian = [kept(0)?, kept(1)?, kept(2)?, kept(3)?];
        // where it meets each body, and the way it pushes: a contact's `ni`, a friction's `t`
        let mut side = |which: usize| {
            let side = if contact {
                names.contact.value(of, which)
            } else {
                names.friction.value(of, which)
            };
            names.read(&mut parts, side?)
        };
        let (ri, rj, along) = (side(0)?, side(1)?, side(2)?);
        let ([xi, fi, ti], [xj, fj, tj]) = (all[i].pushed?, all[j].pushed?);
        let (vi, wi, vj, wj) = (
            all[i].held[2].was,
            all[i].held[3].was,
            all[j].held[2].was,
            all[j].held[3].was,
        );

        // `computeB`
        let (rixn, rjxn) = (crossed(ri, along), crossed(rj, along));
        let now = [negated(along), negated(rixn), along, rjxn];
        for (kept, now) in jacobian.iter_mut().zip(now) {
            kept.now = now;
        }
        let b = equation.number(of, 5)?;
        // (`computeGiMf`)
        let forced = {
            let (first, second) = (scaled(all[i].mass.1, fi), scaled(all[j].mass.1, fj));
            let turning_i = through(&all[i].turning, ti);
            let turning_j = through(&all[j].turning, tj);
            (dot(first, now[0]) + dot(turning_i, now[1]))
                + (dot(second, now[2]) + dot(turning_j, now[3]))
        };
        let b = if contact {
            let a = equation.number(of, 4)?;
            let gap = sub(sub(add(rj, xj), xi), ri);
            let g = dot(along, gap);
            let bounce = names.contact.number(of, 3)? + 1.0;
            let moving =
                bounce * dot(vj, along) - bounce * dot(vi, along) + dot(wj, rjxn) - dot(wi, rixn);
            -g * a - moving * b - step * forced
        } else {
            // (the method asks for `a` and makes nothing of it)
            equation.value(of, 4)?;
            // (`computeGW`)
            let moving = (dot(vi, now[0]) + dot(wi, now[1])) + (dot(vj, now[2]) + dot(wj, now[3]));
            -moving * b - step * forced
        };
        // `computeC`, with `computeGiMGt`
        let eps = equation.number(of, 6)?;
        let mut c = all[i].mass.1 + all[j].mass.1;
        c += dot(through(&all[i].turning, now[1]), now[1]);
        c += dot(through(&all[j].turning, now[3]), now[3]);
        rows.push(Asked {
            of,
            jacobian,
            multiplier: equation.number(of, 9)?,
            row: Row {
                bodies: (i, j),
                jacobian: now,
                b,
                inverse_c: 1.0 / (c + eps),
                eps,
                least: equation.number(of, 7)?,
                most: equation.number(of, 8)?,
                lambda: 0.0,
            },
        });
    }
    Some((all, rows))
}

/// `GSSolver.solve`, whole, for a world whose every equation is a contact's or a
/// friction's: what the method does to every body and every equation, from what `asked`
/// read of them, written when all of it is worked out. Answers the number of passes the
/// method answers, or -1 with nothing changed where `asked` was not sure.
///
/// `given` is the world's bodies, the equations, the step, how many passes at most, the
/// square of the tolerance, and the nine methods `asked` is given.
fn whole<'js>(ctx: Ctx<'js>, given: rquickjs::function::Rest<Value<'js>>) -> Result<i32> {
    let [bodies, equations, step, passes, tolerance, methods @ ..] = &given.0[..] else {
        return Ok(-1);
    };
    let Ok(methods) = <&[Value<'js>; 9]>::try_from(methods) else {
        return Ok(-1);
    };
    let (Some(step), Some(passes), Some(tolerance)) =
        (step.as_number(), passes.as_number(), tolerance.as_number())
    else {
        return Ok(-1);
    };
    // (the method counts up until it is at the number: one it never comes to is left to it)
    if !(passes >= 0.0
        && passes.fract() == 0.0
        && passes <= i32::MAX as f64
        && methods.iter().all(|method| method.is_function()))
    {
        return Ok(-1);
    }
    let passes = passes as i32;
    // (the method does nothing to a world that has no equations, and answers no passes)
    if places::listed(equations.as_raw()) == Some(0) {
        return Ok(0);
    }
    let names = WholeNames::new(&ctx);
    let Some((mut bodies, mut rows)) =
        asked(&names, bodies.as_raw(), equations.as_raw(), step, methods)
    else {
        return Ok(-1);
    };

    let mut pass = 0;
    while pass != passes {
        let mut total = 0.0;
        for Asked { row, .. } in &mut rows {
            let (i, j) = row.bodies;
            let [spatial_i, rotational_i, spatial_j, rotational_j] = row.jacobian;
            // `computeGWlambda`
            let moving = (dot(bodies[i].held[0].now, spatial_i)
                + dot(bodies[i].held[1].now, rotational_i))
                + (dot(bodies[j].held[0].now, spatial_j)
                    + dot(bodies[j].held[1].now, rotational_j));
            let mut delta = row.inverse_c * (row.b - moving - row.eps * row.lambda);
            if row.lambda + delta < row.least {
                delta = row.least - row.lambda;
            } else if row.lambda + delta > row.most {
                delta = row.most - row.lambda;
            }
            row.lambda += delta;
            total += if delta > 0.0 { delta } else { -delta };
            // `addToWlambda`
            let by = bodies[i].mass.1 * delta;
            add_scaled(&mut bodies[i].held[0].now, by, spatial_i);
            let by = bodies[j].mass.1 * delta;
            add_scaled(&mut bodies[j].held[0].now, by, spatial_j);
            let turning = through(&bodies[i].turning, rotational_i);
            add_scaled(&mut bodies[i].held[1].now, delta, turning);
            let turning = through(&bodies[j].turning, rotational_j);
            add_scaled(&mut bodies[j].held[1].now, delta, turning);
        }
        if total * total < tolerance {
            break;
        }
        pass += 1;
    }

    // what the passes came to, times each body's factors, added to its velocities: for the
    // bodies of the world's list
    for body in bodies.iter_mut().filter(|body| !body.outside) {
        for which in 0..2 {
            let (factor, by) = (body.factors[which], body.held[which].now);
            let by = [factor[0] * by[0], factor[1] * by[1], factor[2] * by[2]];
            body.held[which].now = by;
            body.held[which + 2].now = add(by, body.held[which + 2].was);
        }
    }

    // (`asked` read every one of these as a number its object keeps for itself, and nothing
    // has run since: a number goes where each was)
    let changed = |was: f64, now: f64| was.to_bits() != now.to_bits();
    let put = |kept: &Kept| {
        (0..3).all(|axis| {
            !changed(kept.was[axis], kept.now[axis])
                || names.vector.put(kept.of, axis, kept.now[axis])
        })
    };
    let mut put_all = true;
    for body in &bodies {
        put_all &= !changed(body.mass.0, body.mass.1) || names.body.put(body.of, 3, body.mass.1);
        put_all &= put(&body.inertia);
        for (at, now) in body.turning.iter().enumerate() {
            put_all &= !changed(body.turning_was[at], *now)
                || places::put_entry(body.turning_of, at, *now);
        }
        put_all &= body.held.iter().all(put);
    }
    let inverse_step = 1.0 / step;
    for Asked {
        of,
        jacobian,
        multiplier,
        row,
    } in &rows
    {
        put_all &= jacobian.iter().all(put);
        let now = row.lambda * inverse_step;
        put_all &= !changed(*multiplier, now) || names.equation.put(*of, 9, now);
    }
    if !put_all {
        return Err(rquickjs::Exception::throw_message(
            &ctx,
            "a solve could not be written where it was read",
        ));
    }
    Ok(pass)
}

struct HullNames<'js> {
    // a vector and a quaternion, by where their numbers are kept
    vector: Kind<'js, 3>,
    turn: Kind<'js, 4>,
    axes: [Atom<'js>; 3],
    w: Atom<'js>,
    radius: Atom<'js>,
    position: Atom<'js>,
    vertices: Atom<'js>,
    faces: Atom<'js>,
    normals: Atom<'js>,
    edges: Atom<'js>,
    only: Atom<'js>,
    connected: Atom<'js>,
}

impl<'js> HullNames<'js> {
    fn new(ctx: &Ctx<'js>) -> Result<Self> {
        let atom = |name| Atom::from_str(ctx.clone(), name);
        Ok(Self {
            vector: Kind::new(ctx, ["x", "y", "z"]),
            turn: Kind::new(ctx, ["x", "y", "z", "w"]),
            axes: [atom("x")?, atom("y")?, atom("z")?],
            w: atom("w")?,
            radius: atom("boundingSphereRadius")?,
            position: atom("position")?,
            vertices: atom("vertices")?,
            faces: atom("faces")?,
            normals: atom("faceNormals")?,
            edges: atom("uniqueEdges")?,
            only: atom("uniqueAxes")?,
            connected: atom("connectedFaces")?,
        })
    }

    /// A vector whose three numbers are fields it keeps as ordinary ones of its own.
    fn kept(&self, of: Raw) -> Option<Vector> {
        let vector = &self.vector;
        Some([
            vector.number(of, 0)?,
            vector.number(of, 1)?,
            vector.number(of, 2)?,
        ])
    }

    fn vector(&self, of: &Value<'js>) -> Result<Option<Vector>> {
        if let Some(kept) = self.kept(of.as_raw()) {
            return Ok(Some(kept));
        }
        let Some(of) = of.as_object() else {
            return Ok(None);
        };
        let (Some(x), Some(y), Some(z)) = (
            number(of, &self.axes[0])?,
            number(of, &self.axes[1])?,
            number(of, &self.axes[2])?,
        ) else {
            return Ok(None);
        };
        Ok(Some([x, y, z]))
    }

    /// A quaternion, as `[x, y, z, w]`.
    fn turn(&self, of: &Value<'js>) -> Result<Option<[f64; 4]>> {
        let (turn, kept) = (&self.turn, of.as_raw());
        if let (Some(x), Some(y), Some(z), Some(w)) = (
            turn.number(kept, 0),
            turn.number(kept, 1),
            turn.number(kept, 2),
            turn.number(kept, 3),
        ) {
            return Ok(Some([x, y, z, w]));
        }
        let Some(vector) = self.vector(of)? else {
            return Ok(None);
        };
        let w = of.as_object().map(|of| number(of, &self.w)).transpose()?;
        Ok(w.flatten().map(|w| [vector[0], vector[1], vector[2], w]))
    }

    /// The first `count` of a list of vectors, or all of them: nothing for a list that is not
    /// an array of that many vectors.
    fn vectors(&self, list: &Value<'js>, count: Option<usize>) -> Result<Option<Vec<Vector>>> {
        // a list that keeps its entries in a row is read from the row, and an entry of it
        // that is not a vector kept as most are is asked for as before
        let row = list.as_raw();
        let Some(list) = list.as_array() else {
            return Ok(None);
        };
        let count = count.unwrap_or_else(|| places::listed(row).unwrap_or_else(|| list.len()));
        let mut all = Vec::with_capacity(count);
        for index in 0..count {
            let kept = places::entry(row, index).and_then(|entry| self.kept(entry));
            let vector = match kept {
                Some(kept) => kept,
                None => match self.vector(&list.get::<Value>(index)?)? {
                    Some(vector) => vector,
                    None => return Ok(None),
                },
            };
            all.push(vector);
        }
        Ok(Some(all))
    }

    /// A face: which of `vertices` vertices are its corners. Nothing for one that is not an
    /// array of at least one of them.
    fn face(face: &Value<'js>, vertices: usize) -> Result<Option<Vec<usize>>> {
        let row = face.as_raw();
        let Some(face) = face.as_array() else {
            return Ok(None);
        };
        let count = places::listed(row).unwrap_or_else(|| face.len());
        let mut corners = Vec::with_capacity(count);
        for index in 0..count {
            let corner = match places::entry_number(row, index) {
                Some(corner) => Some(corner),
                None => face.get::<Value>(index)?.as_number(),
            };
            match corner {
                Some(corner)
                    if corner >= 0.0 && corner.fract() == 0.0 && corner < vertices as f64 =>
                {
                    corners.push(corner as usize)
                }
                _ => return Ok(None),
            }
        }
        Ok((!corners.is_empty()).then_some(corners))
    }
}

/// A hull where it is: its vertices, its place and its turn.
struct Placed<'a> {
    vertices: &'a [Vector],
    at: Vector,
    turn: [f64; 4],
}

/// `ConvexPolyhedron.project`: the most and the least of a hull along an axis.
fn projected(hull: &Placed, axis: Vector) -> (f64, f64) {
    let [x, y, z, w] = hull.turn;
    // `Transform.vectorToLocalFrame`, and `Transform.pointToLocalFrame` of nowhere
    let local = turned([x, y, z, -w], axis);
    let origin = turned(
        [-x, -y, -z, w],
        [0.0 - hull.at[0], 0.0 - hull.at[1], 0.0 - hull.at[2]],
    );
    let add = dot(origin, local);
    let mut most = dot(hull.vertices[0], local);
    let mut least = most;
    for vertex in &hull.vertices[1..] {
        let along = dot(*vertex, local);
        if along > most {
            most = along;
        }
        if along < least {
            least = along;
        }
    }
    least -= add;
    most -= add;
    if least > most {
        std::mem::swap(&mut least, &mut most);
    }
    (most, least)
}

/// `ConvexPolyhedron.testSepAxis`: how far two hulls overlap along an axis, and nothing where
/// they do not.
fn overlap(a: &Placed, b: &Placed, axis: Vector) -> Option<f64> {
    let (most_a, least_a) = projected(a, axis);
    let (most_b, least_b) = projected(b, axis);
    if most_a < least_b || most_b < least_a {
        return None;
    }
    let (d0, d1) = (most_a - least_b, most_b - least_a);
    Some(if d0 < d1 { d0 } else { d1 })
}

/// `ConvexPolyhedron.clipFaceAgainstPlane`: what is left of a face behind a plane.
fn clipped(face: &[Vector], normal: Vector, constant: f64) -> Vec<Vector> {
    let mut left = Vec::new();
    if face.len() < 2 {
        return left;
    }
    let lerp = |from: Vector, to: Vector, t: f64| -> Vector {
        [
            from[0] + (to[0] - from[0]) * t,
            from[1] + (to[1] - from[1]) * t,
            from[2] + (to[2] - from[2]) * t,
        ]
    };
    let mut first = face[face.len() - 1];
    let mut first_above = dot(normal, first) + constant;
    for &last in face {
        let last_above = dot(normal, last) + constant;
        if first_above < 0.0 {
            if last_above < 0.0 {
                left.push(last);
            } else {
                left.push(lerp(first, last, first_above / (first_above - last_above)));
            }
        } else if last_above < 0.0 {
            left.push(lerp(first, last, first_above / (first_above - last_above)));
            left.push(last);
        }
        first = last;
        first_above = last_above;
    }
    left
}

/// What `convex` found: nothing it could be sure of, two hulls that do not touch, or their
/// contacts.
enum Touch {
    Unsure,
    Apart,
    At(Vec<f64>),
}

/// `Narrowphase.convexConvex`, when it is not told which faces to look at: the contacts
/// between two hulls, each as nine numbers (the contact's `ni`, `ri` and `rj`), in the order
/// the method makes them; false where there are none; nothing, with nothing changed, where
/// it cannot be sure it does as the method does.
///
/// As the method does, with what it calls done in place: `ConvexPolyhedron.findSeparatingAxis`
/// (with `testSepAxis` and `project`), which leaves the axis it comes to in `axis` whether or
/// not the two touch, then `clipAgainstHull`, `clipFaceAgainstHull` (which leaves the faces
/// around the one it clips against on that face, as `connectedFaces`) and
/// `clipFaceAgainstPlane`. Where the method would say that it clamped a depth, that is left
/// to it.
///
/// `given` is the method's two hulls, their places, their turns, the two bodies, and the
/// vector the method keeps its axis in.
fn convex<'js>(ctx: Ctx<'js>, given: rquickjs::function::Rest<Value<'js>>) -> Result<Value<'js>> {
    use rquickjs::IntoJs;
    Ok(match touch(&ctx, &given.0)? {
        Touch::Unsure => Value::new_undefined(ctx),
        Touch::Apart => Value::new_bool(ctx, false),
        Touch::At(contacts) => contacts.into_js(&ctx)?,
    })
}

fn touch<'js>(ctx: &Ctx<'js>, given: &[Value<'js>]) -> Result<Touch> {
    let [first, second, first_at, second_at, first_turn, second_turn, first_body, second_body, axis] =
        given
    else {
        return Ok(Touch::Unsure);
    };
    let (Some(hull_a), Some(hull_b), Some(first_body), Some(second_body), Some(axis)) = (
        first.as_object(),
        second.as_object(),
        first_body.as_object(),
        second_body.as_object(),
        axis.as_object(),
    ) else {
        return Ok(Touch::Unsure);
    };
    let names = HullNames::new(ctx)?;
    let (Some(at_a), Some(at_b), Some(radius_a), Some(radius_b)) = (
        names.vector(first_at)?,
        names.vector(second_at)?,
        number(hull_a, &names.radius)?,
        number(hull_b, &names.radius)?,
    ) else {
        return Ok(Touch::Unsure);
    };
    if distance(at_a, at_b) > radius_a + radius_b {
        return Ok(Touch::Apart);
    }
    let (Some(turn_a), Some(turn_b), Some(body_a), Some(body_b)) = (
        names.turn(first_turn)?,
        names.turn(second_turn)?,
        names.vector(&first_body.get::<_, Value>(names.position.clone())?)?,
        names.vector(&second_body.get::<_, Value>(names.position.clone())?)?,
    ) else {
        return Ok(Touch::Unsure);
    };

    // what the search for an axis reads of a hull: its vertices, the axes it is tested along
    // (the ones it names, or else its faces' normals), and its edges
    let same = first == second;
    let read = |hull: &Object<'js>| -> Result<Option<Searched>> {
        let field = |name: &Atom<'js>| hull.get::<_, Value>(name.clone());
        let Some(vertices) = names.vectors(&field(&names.vertices)?, None)? else {
            return Ok(None);
        };
        let only = field(&names.only)?;
        let named = !(only.is_null() || only.is_undefined());
        let along = if named {
            names.vectors(&only, None)?
        } else {
            match field(&names.faces)?.as_array().map(|faces| faces.len()) {
                Some(count) => names.vectors(&field(&names.normals)?, Some(count))?,
                None => None,
            }
        };
        let edges = names.vectors(&field(&names.edges)?, None)?;
        let (Some(along), Some(edges)) = (along, edges) else {
            return Ok(None);
        };
        Ok((!vertices.is_empty()).then_some((vertices, along, named, edges)))
    };
    let Some((vertices_a, along_a, named_a, edges_a)) = read(hull_a)? else {
        return Ok(Touch::Unsure);
    };
    let read_b = if same {
        Some((
            vertices_a.clone(),
            along_a.clone(),
            named_a,
            edges_a.clone(),
        ))
    } else {
        read(hull_b)?
    };
    let Some((vertices_b, along_b, named_b, edges_b)) = read_b else {
        return Ok(Touch::Unsure);
    };
    let a = Placed {
        vertices: &vertices_a,
        at: at_a,
        turn: turn_a,
    };
    let b = Placed {
        vertices: &vertices_b,
        at: at_b,
        turn: turn_b,
    };

    // `findSeparatingAxis`: the axis the two overlap least along, and nothing once they are
    // found apart along one
    let mut least = f64::MAX;
    let mut found: Option<Vector> = None;
    let apart = 'search: {
        let mut test = |along: Vector| -> bool {
            let Some(depth) = overlap(&a, &b, along) else {
                return false;
            };
            if depth < least {
                least = depth;
                found = Some(along);
            }
            true
        };
        for local in &along_a {
            if !test(turned(turn_a, *local)) {
                break 'search true;
            }
        }
        for local in &along_b {
            if !test(turned(turn_b, *local)) {
                break 'search true;
            }
        }
        for edge_a in &edges_a {
            let [x, y, z] = turned(turn_a, *edge_a);
            for edge_b in &edges_b {
                let [vx, vy, vz] = turned(turn_b, *edge_b);
                let cross = [y * vz - z * vy, z * vx - x * vz, x * vy - y * vx];
                // (`Vec3.almostZero`)
                if (cross[0].abs() > 1e-6 || cross[1].abs() > 1e-6 || cross[2].abs() > 1e-6)
                    && !test(normalized(cross))
                {
                    break 'search true;
                }
            }
        }
        false
    };
    let keep = |vector: Vector| -> Result<()> {
        for (name, value) in names.axes.iter().zip(vector) {
            axis.set(name.clone(), value)?;
        }
        Ok(())
    };
    if apart {
        if let Some(found) = found {
            keep(found)?;
        }
        return Ok(Touch::Apart);
    }
    // (with no axis found the method goes by what `axis` was left as)
    let Some(mut normal) = found else {
        return Ok(Touch::Unsure);
    };
    if dot(sub(at_b, at_a), normal) > 0.0 {
        normal = [-normal[0], -normal[1], -normal[2]];
    }

    // what the clipping reads besides: every face's normal, the second hull's faces, and
    // which vertices each of the first hull's faces has
    let faces = |hull: &Object<'js>| -> Result<Option<rquickjs::Array<'js>>> {
        Ok(hull.get::<_, Value>(names.faces.clone())?.into_array())
    };
    let Some(faces_a) = faces(hull_a)? else {
        return Ok(Touch::Unsure);
    };
    let Some(faces_b) = (if same {
        Some(faces_a.clone())
    } else {
        faces(hull_b)?
    }) else {
        return Ok(Touch::Unsure);
    };
    let normals = |hull: &Object<'js>, faces: usize, along: &[Vector], named: bool| {
        if named {
            names.vectors(&hull.get::<_, Value>(names.normals.clone())?, Some(faces))
        } else {
            Ok(Some(along.to_vec()))
        }
    };
    let Some(normals_a) = normals(hull_a, faces_a.len(), &along_a, named_a)? else {
        return Ok(Touch::Unsure);
    };
    let normals_b = if same {
        Some(normals_a.clone())
    } else {
        normals(hull_b, faces_b.len(), &along_b, named_b)?
    };
    let Some(normals_b) = normals_b else {
        return Ok(Touch::Unsure);
    };
    if normals_a.len() != faces_a.len() || normals_b.len() != faces_b.len() {
        return Ok(Touch::Unsure);
    }

    // `clipAgainstHull`: the second hull's face that looks most along the axis
    let mut most = -f64::MAX;
    let mut closest = None;
    for (face, local) in normals_b.iter().enumerate() {
        let along = dot(turned(turn_b, *local), normal);
        if along > most {
            most = along;
            closest = Some(face);
        }
    }
    let Some(closest) = closest else {
        return Ok(Touch::Unsure);
    };
    let Some(corners) = HullNames::face(&faces_b.get::<Value>(closest)?, vertices_b.len())? else {
        return Ok(Touch::Unsure);
    };
    let mut inside: Vec<Vector> = corners
        .iter()
        .map(|corner| add(at_b, turned(turn_b, vertices_b[*corner])))
        .collect();

    // `clipFaceAgainstHull`: the first hull's face that looks least along the axis
    let mut least = f64::MAX;
    let mut closest = None;
    for (face, local) in normals_a.iter().enumerate() {
        let along = dot(turned(turn_a, *local), normal);
        if along < least {
            least = along;
            closest = Some(face);
        }
    }
    let Some(closest) = closest else {
        // (the method stops here, with no contact)
        keep(normal)?;
        return Ok(Touch::Apart);
    };
    let mut corners_a = Vec::with_capacity(faces_a.len());
    for face in 0..faces_a.len() {
        let Some(corners) = HullNames::face(&faces_a.get::<Value>(face)?, vertices_a.len())? else {
            return Ok(Touch::Unsure);
        };
        corners_a.push(corners);
    }
    // the faces that share a vertex with it, in the order the method comes to them
    let mut connected: Vec<usize> = Vec::new();
    for (face, corners) in corners_a.iter().enumerate() {
        for corner in corners {
            if corners_a[closest].contains(corner) && face != closest && !connected.contains(&face)
            {
                connected.push(face);
            }
        }
    }
    // (`getPlaneConstantOfFace`, and the plane where the hull is)
    let plane = |face: usize| -> (Vector, f64) {
        let constant = -dot(normals_a[face], vertices_a[corners_a[face][0]]);
        let turned = turned(turn_a, normals_a[face]);
        (turned, constant - dot(turned, at_a))
    };
    for side in 0..corners_a[closest].len() {
        let Some(other) = connected.get(side) else {
            return Ok(Touch::Unsure);
        };
        let (plane, constant) = plane(*other);
        inside = clipped(&inside, plane, constant);
    }
    let (plane, constant) = plane(closest);
    let mut contacts = Vec::new();
    for point in inside {
        let depth = dot(plane, point) + constant;
        // (the method says so when it clamps a depth: that is its own to say)
        if depth <= -100.0 {
            return Ok(Touch::Unsure);
        }
        // (the furthest the method takes a point from, 100, is beyond this)
        if depth <= 1e-6 {
            let towards = scaled(depth, [-plane[0], -plane[1], -plane[2]]);
            let ri = sub(add(sub(add(point, towards), at_a), at_a), body_a);
            let rj = sub(add(sub(point, at_b), at_b), body_b);
            contacts.extend_from_slice(&[-normal[0], -normal[1], -normal[2]]);
            contacts.extend_from_slice(&ri);
            contacts.extend_from_slice(&rj);
        }
    }

    keep(normal)?;
    let face: Object = faces_a.get(closest)?;
    face.set(
        names.connected.clone(),
        connected
            .iter()
            .map(|face| *face as f64)
            .collect::<Vec<_>>(),
    )?;
    Ok(if contacts.is_empty() {
        Touch::Apart
    } else {
        Touch::At(contacts)
    })
}

/// What the rewrite library finds as `cannon` on the core.
pub fn install<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    use rquickjs::Function;
    let cannon = Object::new(ctx.clone())?;
    cannon.set("sweep", Function::new(ctx.clone(), sweep)?)?;
    cannon.set("tree", Function::new(ctx.clone(), tree)?)?;
    cannon.set("mesh", Function::new(ctx.clone(), mesh)?)?;
    cannon.set("solve", Function::new(ctx.clone(), solve)?)?;
    cannon.set("whole", Function::new(ctx.clone(), whole)?)?;
    cannon.set("convex", Function::new(ctx.clone(), convex)?)?;
    Ok(cannon)
}
