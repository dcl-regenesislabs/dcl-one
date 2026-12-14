//! The guest's native code for a physics library a scene carries (`js-guest/src/cannon.rs`),
//! held to what the library's own methods do.

use super::{
    http::{assert_logged, run_script},
    Engine,
};

/// A solve done whole by the guest (`cannon.whole`) leaves every body and every equation as
/// the method it stands for leaves them, to the last bit, and answers the number of passes
/// the method answers; and where it is not sure it does, it answers so and has changed
/// nothing.
///
/// The script has the method, and the methods it calls, written out over objects that keep
/// what the library's keep under the library's names: the same sums in the same order.
/// Every world is made twice from one seed, one solved by the script and one by the guest,
/// and the two are then compared number by number. The worlds are of three sorts: ordinary
/// ones, some with equations between bodies their lists do not have (as a solver handed a
/// part of a world at a time meets); ones that are odd in a way the guest is still sure of;
/// and ones it must leave alone, each for one reason (a field behind a getter, an object
/// that is two things to the solve at once, a method that is not the library's).
#[test]
#[ignore = "needs the guest built: see scene-runtime/README.md"]
fn a_solve_done_whole_is_the_method_s() {
    let script = r#"
        const native = require('~system/EngineApi').ecs.cannon;

        let seed = 1;
        const random = () => {
            seed = (Math.imul(seed, 1103515245) + 12345) | 0;
            return ((seed >>> 8) & 0xffffff) / 0x1000000;
        };
        const around = (size) => (random() * 2 - 1) * size;
        const pick = (...of) => of[Math.floor(random() * of.length)];
        const whole = (most) => Math.floor(random() * most);

        class Vec3 {
            constructor(x = 0, y = 0, z = 0) { this.x = x; this.y = y; this.z = z; }
        }
        class Mat3 {
            constructor() { this.elements = [0, 0, 0, 0, 0, 0, 0, 0, 0]; }
        }
        const put = (to, x, y, z) => { to.x = x; to.y = y; to.z = z; };
        const dot = (a, b) => a.x * b.x + a.y * b.y + a.z * b.z;
        const cross = (a, b) => new Vec3(a.y * b.z - a.z * b.y, a.z * b.x - a.x * b.z, a.x * b.y - a.y * b.x);
        const through = (matrix, v) => {
            const e = matrix.elements;
            return new Vec3(e[0] * v.x + e[1] * v.y + e[2] * v.z, e[3] * v.x + e[4] * v.y + e[5] * v.z, e[6] * v.x + e[7] * v.y + e[8] * v.z);
        };
        const addScaled = (to, by, v) => { to.x = to.x + by * v.x; to.y = to.y + by * v.y; to.z = to.z + by * v.z; };

        const SLEEPING = 2;
        const KINEMATIC = 4;
        class Body {
            constructor() {
                this.position = new Vec3();
                this.velocity = new Vec3();
                this.force = new Vec3();
                this.type = 1;
                this.sleepState = 0;
                this.vlambda = new Vec3();
                this.invMass = 0;
                this.torque = new Vec3();
                this.angularVelocity = new Vec3();
                this.invInertia = new Vec3();
                this.invInertiaWorld = new Mat3();
                this.invMassSolve = 0;
                this.invInertiaSolve = new Vec3();
                this.invInertiaWorldSolve = new Mat3();
                this.linearFactor = new Vec3(1, 1, 1);
                this.angularFactor = new Vec3(1, 1, 1);
                this.wlambda = new Vec3();
            }
            updateSolveMassProperties() {
                const still = this.sleepState === SLEEPING || this.type === KINEMATIC;
                this.invMassSolve = still ? 0 : this.invMass;
                const from = this.invInertia;
                if (still) put(this.invInertiaSolve, 0, 0, 0);
                else put(this.invInertiaSolve, from.x, from.y, from.z);
                for (let at = 0; at < 9; at++) {
                    this.invInertiaWorldSolve.elements[at] = still ? 0 : this.invInertiaWorld.elements[at];
                }
            }
        }
        class JacobianElement {
            constructor() { this.spatial = new Vec3(); this.rotational = new Vec3(); }
        }
        class Equation {
            constructor(bi, bj, minForce, maxForce) {
                this.minForce = minForce;
                this.maxForce = maxForce;
                this.bi = bi;
                this.bj = bj;
                this.a = 0;
                this.b = 0;
                this.eps = 0;
                this.jacobianElementA = new JacobianElement();
                this.jacobianElementB = new JacobianElement();
                this.multiplier = 0;
            }
            // the jacobian times two vectors of each body
            times(first, second) {
                const { bi, bj, jacobianElementA: A, jacobianElementB: B } = this;
                return (dot(bi[first], A.spatial) + dot(bi[second], A.rotational)) + (dot(bj[first], B.spatial) + dot(bj[second], B.rotational));
            }
            computeGW() { return this.times('velocity', 'angularVelocity'); }
            computeGWlambda() { return this.times('vlambda', 'wlambda'); }
            computeGiMf() {
                const { bi, bj, jacobianElementA: A, jacobianElementB: B } = this;
                const first = new Vec3(bi.invMassSolve * bi.force.x, bi.invMassSolve * bi.force.y, bi.invMassSolve * bi.force.z);
                const second = new Vec3(bj.invMassSolve * bj.force.x, bj.invMassSolve * bj.force.y, bj.invMassSolve * bj.force.z);
                const turningI = through(bi.invInertiaWorldSolve, bi.torque);
                const turningJ = through(bj.invInertiaWorldSolve, bj.torque);
                return (dot(first, A.spatial) + dot(turningI, A.rotational)) + (dot(second, B.spatial) + dot(turningJ, B.rotational));
            }
            computeGiMGt() {
                const { bi, bj, jacobianElementA: A, jacobianElementB: B } = this;
                let result = bi.invMassSolve + bj.invMassSolve;
                result += dot(through(bi.invInertiaWorldSolve, A.rotational), A.rotational);
                result += dot(through(bj.invInertiaWorldSolve, B.rotational), B.rotational);
                return result;
            }
            computeC() { return this.computeGiMGt() + this.eps; }
            addToWlambda(delta) {
                const { bi, bj, jacobianElementA: A, jacobianElementB: B } = this;
                addScaled(bi.vlambda, bi.invMassSolve * delta, A.spatial);
                addScaled(bj.vlambda, bj.invMassSolve * delta, B.spatial);
                addScaled(bi.wlambda, delta, through(bi.invInertiaWorldSolve, A.rotational));
                addScaled(bj.wlambda, delta, through(bj.invInertiaWorldSolve, B.rotational));
            }
            // the jacobian of an equation that pushes along one line, at a place on each body
            along(line) {
                const { jacobianElementA: A, jacobianElementB: B } = this;
                const first = cross(this.ri, line);
                const second = cross(this.rj, line);
                put(A.spatial, -line.x, -line.y, -line.z);
                put(A.rotational, -first.x, -first.y, -first.z);
                put(B.spatial, line.x, line.y, line.z);
                put(B.rotational, second.x, second.y, second.z);
                return [first, second];
            }
        }
        class ContactEquation extends Equation {
            constructor(bi, bj) {
                super(bi, bj, 0, 1e6);
                this.restitution = 0;
                this.ri = new Vec3();
                this.rj = new Vec3();
                this.ni = new Vec3();
            }
            computeB(h) {
                const { bi, bj, ri, rj, ni } = this;
                const [first, second] = this.along(ni);
                const gap = new Vec3(rj.x + bj.position.x, rj.y + bj.position.y, rj.z + bj.position.z);
                put(gap, gap.x - bi.position.x, gap.y - bi.position.y, gap.z - bi.position.z);
                put(gap, gap.x - ri.x, gap.y - ri.y, gap.z - ri.z);
                const g = dot(ni, gap);
                const bounce = this.restitution + 1;
                const moving = bounce * dot(bj.velocity, ni) - bounce * dot(bi.velocity, ni) + dot(bj.angularVelocity, second) - dot(bi.angularVelocity, first);
                const forced = this.computeGiMf();
                return -g * this.a - moving * this.b - h * forced;
            }
        }
        class FrictionEquation extends Equation {
            constructor(bi, bj, slip) {
                super(bi, bj, -slip, slip);
                this.ri = new Vec3();
                this.rj = new Vec3();
                this.t = new Vec3();
            }
            computeB(h) {
                this.along(this.t);
                const moving = this.computeGW();
                const forced = this.computeGiMf();
                return -moving * this.b - h * forced;
            }
        }

        // the method: what the guest's code stands for
        function solve({ bodies, equations, h, iterations, tolerance }) {
            const count = equations.length;
            let pass = 0;
            if (count !== 0) for (const body of bodies) body.updateSolveMassProperties();
            const lambda = [];
            const sides = [];
            const inverse = [];
            for (let at = 0; at !== count; at++) {
                lambda[at] = 0;
                sides[at] = equations[at].computeB(h);
                inverse[at] = 1 / equations[at].computeC();
            }
            if (count !== 0) {
                for (const body of bodies) {
                    put(body.vlambda, 0, 0, 0);
                    put(body.wlambda, 0, 0, 0);
                }
                for (pass = 0; pass !== iterations; pass++) {
                    let total = 0;
                    for (let at = 0; at !== count; at++) {
                        const c = equations[at];
                        let delta = inverse[at] * (sides[at] - c.computeGWlambda() - c.eps * lambda[at]);
                        if (lambda[at] + delta < c.minForce) delta = c.minForce - lambda[at];
                        else if (lambda[at] + delta > c.maxForce) delta = c.maxForce - lambda[at];
                        lambda[at] += delta;
                        total += delta > 0 ? delta : -delta;
                        c.addToWlambda(delta);
                    }
                    if (total * total < tolerance) break;
                }
                for (const body of bodies) {
                    const { vlambda, wlambda, velocity, angularVelocity, linearFactor, angularFactor } = body;
                    put(vlambda, linearFactor.x * vlambda.x, linearFactor.y * vlambda.y, linearFactor.z * vlambda.z);
                    put(velocity, vlambda.x + velocity.x, vlambda.y + velocity.y, vlambda.z + velocity.z);
                    put(wlambda, angularFactor.x * wlambda.x, angularFactor.y * wlambda.y, angularFactor.z * wlambda.z);
                    put(angularVelocity, wlambda.x + angularVelocity.x, wlambda.y + angularVelocity.y, wlambda.z + angularVelocity.z);
                }
                const inverseStep = 1 / h;
                for (let at = count; at--; ) equations[at].multiplier = lambda[at] * inverseStep;
            }
            return pass;
        }
        const natively = ({ bodies, equations, h, iterations, tolerance }) =>
            native.whole(
                bodies, equations, h, iterations, tolerance,
                Body.prototype.updateSolveMassProperties, ContactEquation.prototype.computeB, FrictionEquation.prototype.computeB,
                Equation.prototype.computeC, Equation.prototype.computeGiMf, Equation.prototype.computeGW, Equation.prototype.computeGiMGt,
                Equation.prototype.computeGWlambda, Equation.prototype.addToWlambda
            );

        // a world, the same one for the same seed: `outside` of its bodies are ones its
        // equations are between and its list does not have
        const number = () => pick(0, -0, 1, around(3), around(3), around(0.01));
        const fill = (v, make) => put(v, make(), make(), make());
        function body() {
            const made = new Body();
            made.sleepState = pick(0, 0, 0, 1, SLEEPING);
            made.type = pick(1, 1, 1, 2, KINEMATIC);
            made.invMass = made.type === 1 ? 1 / (0.5 + random() * 3) : 0;
            fill(made.invInertia, () => (made.type === 1 ? random() * 2 : 0));
            for (const matrix of [made.invInertiaWorld, made.invInertiaWorldSolve]) {
                for (let at = 0; at < 9; at++) matrix.elements[at] = pick(0, around(2), around(2));
            }
            made.invMassSolve = pick(0, made.invMass, around(1));
            fill(made.invInertiaSolve, () => around(1));
            for (const of of [made.vlambda, made.wlambda]) fill(of, () => pick(0, around(1)));
            for (const of of [made.velocity, made.angularVelocity]) fill(of, number);
            const factor = () => pick(1, 1, 1, 1, 1, 1, 0, -0.5, 2, pick(1, Infinity, NaN));
            fill(made.linearFactor, factor);
            fill(made.angularFactor, factor);
            fill(made.position, () => around(10));
            fill(made.force, () => around(20));
            fill(made.torque, () => around(5));
            return made;
        }
        function world(of, outside = 0) {
            seed = of;
            const bodies = [];
            for (let more = 2 + whole(9); more > 0; more--) bodies.push(body());
            const between = [...bodies];
            for (let more = outside; more > 0; more--) between.push(body());
            const equations = [];
            for (let more = 2 + whole(24); more > 0; more--) {
                const bi = between[whole(between.length)];
                const bj = between[whole(between.length)];
                const made = random() < 0.4 ? new ContactEquation(bi, bj) : new FrictionEquation(bi, bj, random() * 10);
                made.a = random() * 200;
                made.b = random() * 2;
                made.eps = pick(0, random() * 0.01, random() * 0.01);
                made.multiplier = around(5);
                fill(made.ri, () => around(1));
                fill(made.rj, () => around(1));
                fill(made.ni ?? made.t, () => around(1));
                if (made.ni) made.restitution = pick(0, 0.3);
                for (const element of [made.jacobianElementA, made.jacobianElementB]) {
                    fill(element.spatial, () => around(1));
                    fill(element.rotational, () => around(1));
                }
                equations.push(made);
            }
            return { bodies, equations, between, h: pick(1 / 60, 1 / 30, 0.01), iterations: pick(0, 1, 4, 7, 10), tolerance: pick(1e-14, 1e-14, 0.0025, 4) };
        }

        // every number of a world, to tell two worlds apart by
        const vectors = ['position', 'velocity', 'force', 'vlambda', 'torque', 'angularVelocity', 'invInertia', 'invInertiaSolve', 'linearFactor', 'angularFactor', 'wlambda'];
        function numbers({ between, equations }) {
            const all = [];
            const vector = (v) => all.push(v.x, v.y, v.z);
            for (const of of between) {
                all.push(of.sleepState, of.type, of.invMass, of.invMassSolve);
                for (const name of vectors) vector(of[name]);
                all.push(...of.invInertiaWorld.elements, ...of.invInertiaWorldSolve.elements);
            }
            for (const of of equations) {
                all.push(of.minForce, of.maxForce, of.a, of.b, of.eps, of.multiplier, of.restitution ?? 0);
                for (const v of [of.ri, of.rj, of.ni ?? of.t]) vector(v);
                for (const element of [of.jacobianElementA, of.jacobianElementB]) vector(element.spatial), vector(element.rotational);
            }
            return all;
        }
        const same = (one, other) => one.length === other.length && one.every((n, at) => Object.is(n, other[at]));

        // ways a world is odd
        const behind = (of, name) => {
            let kept = of[name];
            Object.defineProperty(of, name, { get: () => kept, set: (value) => (kept = value), enumerable: true, configurable: true });
        };
        const again = (of, name) => { const kept = of[name]; delete of[name]; of[name] = kept; };
        class Mine extends Body {}
        class Yours extends ContactEquation {}
        class Heavy extends Body {
            updateSolveMassProperties() { super.updateSolveMassProperties(); }
        }
        class Other extends Equation {
            computeB() { return 0; }
        }
        const sure = {
            'fields kept in another order': ({ bodies, equations }) => {
                again(bodies[0], 'velocity'), again(bodies[0], 'sleepState'), again(bodies[1].vlambda, 'x');
                again(equations[0], 'eps'), again(equations[1].jacobianElementA, 'spatial');
            },
            'fields of the scene\'s': ({ bodies, equations }) => { bodies[0].mine = 1; bodies[1].velocity.w = 2; equations[0].mine = 3; },
            'a class of bodies': ({ bodies }) => Object.setPrototypeOf(bodies[1], Mine.prototype),
            'a class of contacts': ({ equations }) => { for (const of of equations) if (of.ni) Object.setPrototypeOf(of, Yours.prototype); },
            'one factor for two bodies': ({ bodies }) => { bodies[1].linearFactor = bodies[0].linearFactor; bodies[1].angularFactor = bodies[0].linearFactor; },
            'one place for two equations': ({ equations }) => { equations[1].ri = equations[0].ri; equations[1].rj = equations[0].ri; },
            'an equation between a body and itself': ({ equations }) => { equations[0].bj = equations[0].bi; },
            'every body asleep': ({ bodies }) => { for (const of of bodies) of.sleepState = SLEEPING; },
            'a list a body was taken out of': ({ bodies }) => { bodies.splice(1, 0, new Body()); bodies.splice(1, 1); },
            'no passes': (made) => { made.iterations = 0; },
            'nothing to stop early for': (made) => { made.tolerance = 0; },
            'no equations': ({ equations }) => { equations.length = 0; },
            'a body taken out of its world': ({ bodies, equations }) => { bodies.splice(bodies.indexOf(equations[0].bi), 1); },
            'every body taken out of its world': ({ bodies }) => { bodies.length = 0; },
            'a class of bodies with a method of its own, outside': ({ bodies, equations }) => {
                bodies.splice(bodies.indexOf(equations[0].bi), 1);
                Object.setPrototypeOf(equations[0].bi, Heavy.prototype);
            },
        };
        // a body an equation is between, taken out of its world's list
        const out = ({ bodies, equations }) => {
            const taken = equations[0].bi;
            bodies.splice(bodies.indexOf(taken), 1);
            return taken;
        };
        const unsure = {
            'a number behind a getter': ({ bodies }) => behind(bodies[0].velocity, 'x'),
            'a body\'s number behind a getter': ({ bodies }) => behind(bodies[1], 'invMassSolve'),
            'a body\'s vector behind a getter': ({ bodies }) => behind(bodies[1], 'wlambda'),
            'an equation\'s number behind a getter': ({ equations }) => behind(equations[0], 'eps'),
            'a jacobian behind a getter': ({ equations }) => behind(equations[1].jacobianElementB, 'rotational'),
            'a proxy for a vector': ({ bodies }) => { bodies[0].wlambda = new Proxy(bodies[0].wlambda, {}); },
            'a proxy for a body': ({ bodies }) => { bodies[0] = new Proxy(bodies[0], {}); },
            'a frozen vector': ({ bodies }) => Object.freeze(bodies[0].vlambda),
            'a number not to be written': ({ equations }) => Object.defineProperty(equations[0], 'multiplier', { writable: false }),
            'a vector that inherits its numbers': ({ bodies }) => { bodies[0].velocity = Object.create(bodies[0].velocity); },
            'a text for a number': ({ bodies }) => { bodies[0].angularVelocity.y = '1'; },
            'nothing for a number': ({ equations }) => { equations[0].maxForce = undefined; },
            'one velocity for two bodies': ({ bodies }) => { bodies[1].velocity = bodies[0].velocity; },
            'one vector for two things of a body': ({ bodies }) => { bodies[0].wlambda = bodies[0].vlambda; },
            'a vector read as one thing and written as another': ({ equations }) => { equations[0].ri = equations[0].bi.velocity; },
            'one jacobian for two equations': ({ equations }) => { equations[1].jacobianElementA = equations[0].jacobianElementA; },
            'one matrix for two bodies': ({ bodies }) => { bodies[1].invInertiaWorldSolve = bodies[0].invInertiaWorldSolve; },
            'a body twice': ({ bodies }) => bodies.push(bodies[0]),
            'an equation twice': ({ equations }) => equations.push(equations[0]),
            'an equation of another kind': ({ equations }) => Object.setPrototypeOf(equations[1], Other.prototype),
            'an equation with a method of its own': ({ equations }) => { equations[0].addToWlambda = function (delta) { Equation.prototype.addToWlambda.call(this, delta); }; },
            'a class of bodies with a method of its own': ({ bodies }) => Object.setPrototypeOf(bodies[1], Heavy.prototype),
            'a matrix of eight': ({ bodies }) => { bodies[0].invInertiaWorldSolve.elements.length = 8; },
            'typed numbers for a matrix': ({ bodies }) => { bodies[0].invInertiaWorldSolve.elements = new Float64Array(9); },
            'a list longer than its bodies': ({ bodies }) => { bodies.length += 1; },
            'a list written past its end': ({ equations }) => { equations[equations.length + 2] = equations[0]; equations.length -= 3; },
            'something that is no body': ({ bodies }) => bodies.push({}),
            'passes that are no count': (made) => { made.iterations = 2.5; },
            'fewer passes than none': (made) => { made.iterations = -1; },
            'a text for the step': (made) => { made.h = '0.01'; },
            'outside, a number behind a getter': (made) => behind(out(made).vlambda, 'x'),
            'outside, its solve mass behind a getter': (made) => behind(out(made), 'invMassSolve'),
            'outside, a frozen vector': (made) => Object.freeze(out(made).wlambda),
            'outside, a proxy for the body': (made) => { made.equations[0].bi = new Proxy(out(made), {}); },
            'outside, one vector with a body of the world': (made) => { out(made).vlambda = made.bodies[0].vlambda; },
            'outside, its velocity one of the world\'s': (made) => { out(made).velocity = made.bodies[0].velocity; },
            'outside, a matrix of eight': (made) => { out(made).invInertiaWorldSolve.elements.length = 8; },
            'outside, something that is no body': (made) => { made.equations[0].bj = {}; },
        };

        async function run() {
            // ordinary worlds, and ones with bodies their lists do not have
            for (const [what, outside] of [['worlds', 0], ['worlds with bodies from outside', 3]]) {
                let alike = 0;
                const differ = [];
                for (let of = 1; of <= 300; of++) {
                    const [one, other] = [world(of, outside), world(of, outside)];
                    const answers = [solve(one), natively(other)];
                    if (answers[0] === answers[1] && same(numbers(one), numbers(other))) alike += 1;
                    else differ.push(`${of} (${answers})`);
                }
                console.log(`${what}: ${alike} the same, ${differ.length} not ${differ.slice(0, 5)}`);
            }
            for (const [name, odd] of Object.entries(sure)) {
                let alike = 0;
                const differ = [];
                for (let of = 1001; of <= 1010; of++) {
                    const [one, other] = [world(of), world(of)];
                    odd(one), odd(other);
                    const answers = [solve(one), natively(other)];
                    if (answers[0] === answers[1] && same(numbers(one), numbers(other))) alike += 1;
                    else differ.push(`${of} (${answers})`);
                }
                console.log(`${name}: ${alike} the same, ${differ.length} not ${differ.slice(0, 5)}`);
            }
            for (const [name, odd] of Object.entries(unsure)) {
                let left = 0;
                const touched = [];
                for (let of = 2001; of <= 2005; of++) {
                    const [one, other] = [world(of), world(of)];
                    odd(one), odd(other);
                    const answer = natively(other);
                    const read = (made) => numbers({ between: made.between, equations: made.equations.filter((equation) => equation) });
                    if (answer === -1 && same(read(one), read(other))) left += 1;
                    else touched.push(`${of} (${answer})`);
                }
                console.log(`${name}: ${left} left alone, ${touched.length} not ${touched.slice(0, 5)}`);
            }
        }
    "#;
    let logs = run_script(script, Engine::default(), None, 4);
    let mut expected = vec![
        "worlds: 300 the same, 0 not ".to_owned(),
        "worlds with bodies from outside: 300 the same, 0 not ".to_owned(),
    ];
    for sure in [
        "fields kept in another order",
        "fields of the scene's",
        "a class of bodies",
        "a class of contacts",
        "one factor for two bodies",
        "one place for two equations",
        "an equation between a body and itself",
        "every body asleep",
        "a list a body was taken out of",
        "no passes",
        "nothing to stop early for",
        "no equations",
        "a body taken out of its world",
        "every body taken out of its world",
        "a class of bodies with a method of its own, outside",
    ] {
        expected.push(format!("{sure}: 10 the same, 0 not "));
    }
    for unsure in [
        "a number behind a getter",
        "a body's number behind a getter",
        "a body's vector behind a getter",
        "an equation's number behind a getter",
        "a jacobian behind a getter",
        "a proxy for a vector",
        "a proxy for a body",
        "a frozen vector",
        "a number not to be written",
        "a vector that inherits its numbers",
        "a text for a number",
        "nothing for a number",
        "one velocity for two bodies",
        "one vector for two things of a body",
        "a vector read as one thing and written as another",
        "one jacobian for two equations",
        "one matrix for two bodies",
        "a body twice",
        "an equation twice",
        "an equation of another kind",
        "an equation with a method of its own",
        "a class of bodies with a method of its own",
        "a matrix of eight",
        "typed numbers for a matrix",
        "a list longer than its bodies",
        "a list written past its end",
        "something that is no body",
        "passes that are no count",
        "fewer passes than none",
        "a text for the step",
        "outside, a number behind a getter",
        "outside, its solve mass behind a getter",
        "outside, a frozen vector",
        "outside, a proxy for the body",
        "outside, one vector with a body of the world",
        "outside, its velocity one of the world's",
        "outside, a matrix of eight",
        "outside, something that is no body",
    ] {
        expected.push(format!("{unsure}: 5 left alone, 0 not "));
    }
    let expected = expected.iter().map(String::as_str).collect::<Vec<_>>();
    assert_logged(&logs, &expected);
}
