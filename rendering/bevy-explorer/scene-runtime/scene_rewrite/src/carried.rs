//! A library a scene carries besides the SDK, and the methods of it the rewrite replaces.
//!
//! A reference is a build of the library with its names kept, as an SDK's is (`seams.rs`):
//! the bundler's comment above the library's file says which functions are its own, and a
//! function's print says where it is in a minified bundle.
//!
//! What is learnt is a method at a time and not the library whole: the print of each method
//! that is replaced, and of each method whose work the replacement takes on with it. A bundle
//! that has all of those for a method has that method replaced, whichever release of the
//! library it was built from and whatever else of the library it kept.
//!
//! A replaced method keeps its body, as a function the rewrite library is given along with
//! what the method was given: the library calls the host's native code where there is some
//! and it is sure of what it was handed, and the method's own body otherwise.

use std::{collections::HashMap, path::Path};

use crate::{
    read::Form,
    seams::{files, unnumbered, Script},
};

/// A method the rewrite replaces.
pub struct Seam {
    /// the method, by its class and its own name
    pub path: &'static str,
    /// the rewrite library's function that takes its place
    pub with: &'static str,
    /// the methods of its class's parents the library's function is handed, to be sure the
    /// object it is called on still has them
    pub inherited: &'static [&'static str],
    /// the methods whose work the native code does itself: each has to be the bundle's too
    pub relies_on: &'static [&'static str],
    /// those of them the library is told of where the bundle's class has them, so that its
    /// function can be sure the method an object has is that one
    pub told: &'static [&'static str],
    /// what the method uses of the script around it that the library's function is handed
    /// too, after everything else, by the names a reference has for them
    pub handed: &'static [&'static str],
    /// the methods the native code does the work of as well where the bundle has every one
    /// of them: a bundle that does not still has the method replaced, with those left to it
    pub further: &'static [&'static str],
    /// those of them the library is told of, where the bundle has them all: its function
    /// does the further work only where it was told of every one
    pub further_told: &'static [&'static str],
}

/// A library: the file of it a reference's comments name, and its methods that are replaced.
pub struct Carried {
    pub file: &'static str,
    /// the rewrite library's function that is told of a method: its name here, and itself
    pub tells: &'static str,
    pub seams: &'static [Seam],
}

pub const CARRIED: &[Carried] = &[Carried {
    file: "cannon-es/dist/cannon-es.js",
    tells: "cannon.own",
    seams: &[
        Seam {
            path: "SAPBroadphase.collisionPairs",
            with: "cannon.sweep",
            inherited: &[
                "needBroadphaseCollision",
                "intersectionTest",
                "doBoundingSphereBroadphase",
            ],
            relies_on: &[
                "Broadphase.needBroadphaseCollision",
                "Broadphase.intersectionTest",
                "Broadphase.doBoundingSphereBroadphase",
                "SAPBroadphase.checkBounds",
                "Vec3.vsub",
                "Vec3.lengthSquared",
                "Vec3.dot",
            ],
            told: &[],
            handed: &[],
            further: &[],
            further_told: &[],
        },
        Seam {
            path: "Narrowphase.sphereTrimesh",
            with: "cannon.mesh",
            inherited: &[],
            relies_on: &[
                "Trimesh.getTrianglesInAABB",
                "OctreeNode.aabbQuery",
                "AABB.overlaps",
                "AABB.copy",
                "Trimesh.getVertex",
                "Trimesh._getUnscaledVertex",
                "Trimesh.getTriangleVertices",
                "Trimesh.getNormal",
                "Transform.pointToLocalFrame",
                "Transform.pointToWorldFrame",
                "Transform.vectorToWorldFrame",
                "Quaternion.vmult",
                "Quaternion.conjugate",
                "Ray.pointInTriangle",
                "Vec3.vsub",
                "Vec3.vadd",
                "Vec3.scale",
                "Vec3.normalize",
                "Vec3.distanceTo",
                "Vec3.dot",
                "Vec3.lengthSquared",
                "Vec3.copy",
                "Vec3.set",
            ],
            told: &[],
            // the list of triangles it keeps between calls, which it leaves full when it is
            // only asked whether the two touch
            handed: &["sphereTrimesh_triangles"],
            further: &[],
            further_told: &[],
        },
        Seam {
            path: "GSSolver.solve",
            with: "cannon.solve",
            inherited: &[],
            // what it asks of each equation on every pass: the rest is still the equation's own
            relies_on: &[
                "Equation.computeGWlambda",
                "Equation.addToWlambda",
                "JacobianElement.multiplyVectors",
                "Mat3.vmult",
                "Vec3.dot",
                "Vec3.addScaledVector",
            ],
            told: &["Equation.computeGWlambda", "Equation.addToWlambda"],
            // the lists it keeps its working numbers in
            handed: &[
                "GSSolver_solve_invCs",
                "GSSolver_solve_Bs",
                "GSSolver_solve_lambda",
            ],
            // the rest of the method, for a world whose equations are all contacts' and
            // frictions': what it asks of each body and each equation before its passes,
            // and what it does with the bodies after them
            further: &[
                "Body.updateSolveMassProperties",
                "ContactEquation.computeB",
                "FrictionEquation.computeB",
                "Equation.computeC",
                "Equation.computeGiMf",
                "Equation.computeGW",
                "Equation.computeGiMGt",
                "Mat3.setZero",
                "Mat3.copy",
                "Vec3.setZero",
                "Vec3.copy",
                "Vec3.set",
                "Vec3.cross",
                "Vec3.negate",
                "Vec3.vadd",
                "Vec3.vsub",
                "Vec3.scale",
                "Vec3.vmul",
            ],
            further_told: &[
                "Body.updateSolveMassProperties",
                "ContactEquation.computeB",
                "FrictionEquation.computeB",
                "Equation.computeC",
                "Equation.computeGiMf",
                "Equation.computeGW",
                "Equation.computeGiMGt",
            ],
        },
        Seam {
            path: "Narrowphase.convexConvex",
            with: "cannon.convex",
            inherited: &[],
            relies_on: &[
                "ConvexPolyhedron.findSeparatingAxis",
                "ConvexPolyhedron.testSepAxis",
                "ConvexPolyhedron.project",
                "ConvexPolyhedron.clipAgainstHull",
                "ConvexPolyhedron.clipFaceAgainstHull",
                "ConvexPolyhedron.clipFaceAgainstPlane",
                "ConvexPolyhedron.getPlaneConstantOfFace",
                "Transform.vectorToLocalFrame",
                "Transform.pointToLocalFrame",
                "Quaternion.vmult",
                "Quaternion.conjugate",
                "Vec3.cross",
                "Vec3.almostZero",
                "Vec3.normalize",
                "Vec3.negate",
                "Vec3.lerp",
                "Vec3.scale",
                "Vec3.vadd",
                "Vec3.vsub",
                "Vec3.distanceTo",
                "Vec3.dot",
                "Vec3.copy",
                "Vec3.setZero",
            ],
            // what it calls on its first hull: a hull of a class of the scene's may have its own
            told: &[
                "ConvexPolyhedron.findSeparatingAxis",
                "ConvexPolyhedron.testSepAxis",
                "ConvexPolyhedron.clipAgainstHull",
                "ConvexPolyhedron.clipFaceAgainstHull",
                "ConvexPolyhedron.clipFaceAgainstPlane",
                "ConvexPolyhedron.getPlaneConstantOfFace",
            ],
            // the vector it keeps the axis it found in, which a later call may go by
            handed: &["convexConvex_sepAxis"],
            further: &[],
            further_told: &[],
        },
        // (no native code: the library's function has the engine's own `fill` do the loop)
        Seam {
            path: "ArrayCollisionMatrix.reset",
            with: "cannon.reset",
            inherited: &[],
            relies_on: &[],
            told: &[],
            handed: &[],
            further: &[],
            further_told: &[],
        },
    ],
}];

/// The file of a table that says which of a method's names are handed on: where each is
/// among what the method uses of the script around it.
fn handed_file(path: &str) -> String {
    format!("{path}#handed")
}

/// Between two prints in one file of a table: a character no print has.
const ANOTHER: char = '\u{4}';

/// What marks a table's folder as a library's and not an SDK's: `cannon-es@0.20.0`.
pub const OF_A_LIBRARY: char = '@';

/// The functions of one file of a reference, each by the names around it and its own. A
/// bundler that keeps names puts `_` before a class's own where the class names itself.
pub fn of_file<'a>(
    reference: &'a Script,
    file: &'a str,
) -> impl Iterator<Item = (usize, String)> + 'a {
    let files = files(&reference.read.comments);
    reference
        .read
        .functions
        .iter()
        .enumerate()
        .filter(move |(_, function)| {
            let after = files.partition_point(|(at, _)| *at <= function.start);
            after
                .checked_sub(1)
                .is_some_and(|index| files[index].1 == file)
                && !function.wraps_a_module()
        })
        .map(|(index, function)| {
            (
                index,
                unnumbered(&function.path)
                    .trim_start_matches('_')
                    .to_owned(),
            )
        })
}

/// Every method that is named for a library: those replaced, and those relied on.
fn learnt(carried: &Carried) -> Vec<&'static str> {
    let mut all = Vec::new();
    for seam in carried.seams {
        for path in std::iter::once(&seam.path)
            .chain(seam.relies_on)
            .chain(seam.further)
        {
            if !all.contains(path) {
                all.push(*path);
            }
        }
    }
    all
}

/// Write what the rewrite looks for of a library, from a reference of one release of it,
/// into `<tables>/<release>`: a file to a method, named as the method is.
pub fn learn(reference: &str, file: &str, release: &str, tables: &str) -> Result<(), String> {
    if !release.contains(OF_A_LIBRARY) {
        return Err(format!(
            "{release} is not a library's release: name it as `name{OF_A_LIBRARY}version`"
        ));
    }
    let carried = CARRIED
        .iter()
        .find(|carried| carried.file == file)
        .ok_or_else(|| format!("nothing of {file} is replaced"))?;
    let reference = Script::open(reference)?;
    let directory = Path::new(tables).join(release);
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    for path in learnt(carried) {
        // (a class whose name ends in a number is found as the others are, without it)
        let sought = unnumbered(path);
        let found = of_file(&reference, file)
            .filter(|(_, of)| *of == sought)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let replaced = carried.seams.iter().any(|seam| seam.path == path);
        // A method that is replaced is one function. One that is relied on may be two of a
        // name, a class's own and its objects': both are learnt, and both looked for.
        if found.is_empty() || (replaced && found.len() != 1) {
            return Err(format!(
                "the reference has {} functions called {path} in {file}",
                found.len()
            ));
        }
        let index = found[0];
        let prints = found
            .iter()
            .map(|index| reference.prints[*index].text.as_str())
            .collect::<Vec<_>>()
            .join(&ANOTHER.to_string());
        let to = directory.join(path);
        std::fs::write(&to, prints).map_err(|error| format!("{}: {error}", to.display()))?;
        let Some(seam) = carried.seams.iter().find(|seam| seam.path == path) else {
            continue;
        };
        if seam.handed.is_empty() {
            continue;
        }
        let mut places = Vec::new();
        for name in seam.handed {
            let at = reference.prints[index]
                .free
                .iter()
                .position(|free| free == name)
                .ok_or_else(|| format!("the reference's {path} does not use {name}"))?;
            places.push(at.to_string());
        }
        let to = directory.join(handed_file(path));
        std::fs::write(&to, places.join(","))
            .map_err(|error| format!("{}: {error}", to.display()))?;
    }
    println!(
        "{release}: learnt {} methods of {file}",
        learnt(carried).len()
    );
    Ok(())
}

/// What is known of one release of a library: each method's print, by the method.
pub struct Known {
    pub release: String,
    prints: HashMap<String, String>,
}

/// The names of the files of every library's table: a release has those of one library.
pub fn file_names() -> impl Iterator<Item = String> {
    let methods = CARRIED.iter().flat_map(learnt).map(str::to_owned);
    let handed = CARRIED
        .iter()
        .flat_map(|carried| carried.seams)
        .filter(|seam| !seam.handed.is_empty())
        .map(|seam| handed_file(seam.path));
    methods.chain(handed)
}

impl Known {
    /// A release's table, from whichever of the files it has.
    pub fn of(release: String, file: impl Fn(&str) -> Option<String>) -> Self {
        let prints = file_names()
            .filter_map(|name| {
                let text = file(&name)?;
                Some((name, text))
            })
            .collect();
        Self { release, prints }
    }

    pub fn files(&self) -> impl Iterator<Item = (&str, &str)> {
        let mut all = self
            .prints
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str()))
            .collect::<Vec<_>>();
        all.sort();
        all.into_iter()
    }
}

/// What is put in a bundle for the methods of the libraries it carries: where each goes, what
/// goes there, and what to say of it. `host` is what the bundle asks its host's module with.
pub fn puts(
    bundle: &Script,
    known: &[Known],
    library: &str,
    host: &str,
) -> Vec<(u32, u32, String, String)> {
    let text = &bundle.text;
    let places = |print: &str| {
        (0..bundle.prints.len())
            .filter(|&index| bundle.prints[index].text == print)
            .collect::<Vec<_>>()
    };
    let mut puts: Vec<(u32, u32, String, String)> = Vec::new();
    let own = |path: &'static str| path.rsplit('.').next().unwrap_or(path);
    for (carried, seam) in CARRIED
        .iter()
        .flat_map(|carried| carried.seams.iter().map(move |seam| (carried, seam)))
    {
        let name = own(seam.path);
        for release in known {
            let Some(print) = release.prints.get(seam.path) else {
                continue;
            };
            let has = |path: &&str| {
                release.prints.get(*path).is_some_and(|prints| {
                    prints.split(ANOTHER).all(|print| !places(print).is_empty())
                })
            };
            let relied = seam.relies_on.iter().all(has);
            let [only] = places(print)[..] else {
                continue;
            };
            let function = &bundle.read.functions[only];
            let plain = function.form == Form::Expression
                && !function.is_async
                && !function.generator
                && function.name.as_deref() == Some(name);
            let (true, true, Some((start, end))) = (relied, plain, function.block) else {
                continue;
            };
            let takes = text[function.start as usize..start as usize].trim_end();
            let body = &text[start as usize..end as usize];
            // the body becomes a function of its own, where `super` cannot be written
            if !takes.starts_with('(') || body.contains("super") {
                continue;
            }
            if puts.iter().any(|(at, ..)| *at == start) {
                continue;
            }
            // what it is handed of the script around it, by the bundle's names for them
            let mut handed = String::new();
            let mut all = true;
            if !seam.handed.is_empty() {
                let places = release.prints.get(&handed_file(seam.path));
                let places = places.map(|places| places.split(',').collect::<Vec<_>>());
                for at in 0..seam.handed.len() {
                    let name = places
                        .as_ref()
                        .and_then(|places| places.get(at)?.trim().parse::<usize>().ok())
                        .and_then(|place| bundle.prints[only].free.get(place));
                    match name {
                        Some(name) => handed.push_str(&format!(",{name}")),
                        None => all = false,
                    }
                }
            }
            if !all {
                continue;
            }
            // where the library is told of a method: in the class, after the method
            let tell = |path: &'static str| {
                let found = release.prints.get(path).map(|print| places(print));
                let Some([only]) = found.as_deref() else {
                    return None;
                };
                let function = &bundle.read.functions[*only];
                if !function.of_a_class || function.name.as_deref() != Some(own(path)) {
                    return None;
                }
                Some((
                    function.end,
                    function.end,
                    format!(
                        "static{{{library}.{}(\"{path}\",this.prototype.{})}}",
                        carried.tells,
                        own(path)
                    ),
                    format!("{path} of {} told", release.release),
                ))
            };
            let Some(mut told) = seam
                .told
                .iter()
                .map(|path| tell(path))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            // (what it is told of for the further work, or nothing of it)
            if seam.further.iter().all(has) {
                let further = seam.further_told.iter().map(|path| tell(path));
                told.extend(further.collect::<Option<Vec<_>>>().unwrap_or_default());
            }
            for put in told {
                if !puts
                    .iter()
                    .any(|(start, end, ..)| (*start, *end) == (put.0, put.1))
                {
                    puts.push(put);
                }
            }
            let inherited = seam
                .inherited
                .iter()
                .map(|method| format!("super.{method}"))
                .collect::<Vec<_>>()
                .join(",");
            puts.push((
                start,
                end,
                format!(
                    "{{return {library}.{}(this,()=>{host}.ecs,[{inherited}],function{takes}{body},arguments{handed})}}",
                    seam.with
                ),
                format!("{} of {} as {}", seam.path, release.release, seam.with),
            ));
        }
    }
    puts
}

/// Every function of a file of the reference, and how many functions of the bundle print
/// as it does.
pub fn report(bundle: &str, reference: &str, file: &str) -> Result<(), String> {
    let bundle = Script::open(bundle)?;
    let reference = Script::open(reference)?;
    let mut in_bundle: HashMap<&str, usize> = HashMap::new();
    for print in &bundle.prints {
        *in_bundle.entry(&print.text).or_default() += 1;
    }
    let mut in_reference: HashMap<&str, usize> = HashMap::new();
    for (index, _) in of_file(&reference, file) {
        *in_reference
            .entry(&reference.prints[index].text)
            .or_default() += 1;
    }
    let (mut all, mut once, mut absent, mut shared) = (0, 0, 0, 0);
    for (index, path) in of_file(&reference, file) {
        let text = reference.prints[index].text.as_str();
        let hits = in_bundle.get(text).copied().unwrap_or(0);
        let twice = in_reference[text];
        all += 1;
        let status = match (hits, twice) {
            (0, _) => {
                absent += 1;
                "-".to_owned()
            }
            (1, 1) => {
                once += 1;
                "Y".to_owned()
            }
            _ => {
                shared += 1;
                format!("amb({hits}x{twice})")
            }
        };
        println!("{path} {status} {}", text.len());
    }
    if all == 0 {
        return Err(format!("the reference has no function in {file}"));
    }
    println!(
        "{file}: {all} functions; in the bundle once {once}, not at all {absent}, printing as another does {shared}"
    );
    Ok(())
}
