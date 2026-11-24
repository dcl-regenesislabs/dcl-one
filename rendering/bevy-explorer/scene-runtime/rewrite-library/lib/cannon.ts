// What a rewritten bundle's copy of cannon-es calls in place of the methods the rewrite
// replaced (scene_rewrite/src/carried.rs says which, and writes each call).
//
// Every function here is given the object the method was called on, a way to ask the host for
// its core, the methods of the class's parents it relies on, the method's own body as a
// function, and what the method was given. The host's native code (`cannon` on its core:
// js-guest/src/cannon.rs) does the method's work where there is such code, the object is one
// whose methods are still the library's own, and the native code says it was sure of what it
// read. Otherwise the method's own body runs, on the same object with the same arguments, so a
// bundle on a host without the code does exactly as it did.

/** The host's native code for cannon-es. */
type Native = {
  /**
   * `SAPBroadphase.collisionPairs` for bounding spheres, over a sorted list: adds the pairs
   * to the two arrays and answers true, or adds nothing and answers false.
   */
  sweep(bodies: unknown[], axisIndex: number, first: unknown[], second: unknown[]): boolean
  /** Reads a mesh's octree and answers the number to ask of it by, or -1 for one it cannot read. */
  tree(root: unknown): number
  /**
   * `Narrowphase.sphereTrimesh` when it is asked for contacts: nine numbers a contact (its `ni`,
   * `ri` and `rj`), in the method's order, or nothing where it is not sure.
   */
  mesh(tree: number, ...given: unknown[]): number[] | undefined
  /**
   * The passes of `GSSolver.solve` over its equations, and the multiplier it sets on each: the
   * number of passes the method answers, or -1 with nothing changed where it is not sure.
   */
  solve(
    equations: unknown[],
    Bs: number[],
    invCs: number[],
    lambda: number[],
    iterations: number,
    toleranceSquared: number,
    inverseStep: number,
    computeGWlambda: unknown,
    addToWlambda: unknown
  ): number
  /**
   * `GSSolver.solve`, whole, for a world whose every equation is a contact's or a friction's:
   * the number of passes the method answers, or -1 with nothing changed where it is not sure.
   * `methods` is the nine the library's own code would call on the bodies and the equations.
   */
  whole(
    bodies: unknown[],
    equations: unknown[],
    h: number,
    iterations: number,
    toleranceSquared: number,
    ...methods: unknown[]
  ): number
  /**
   * `Narrowphase.convexConvex` when it is not told which faces to look at: nine numbers a
   * contact (its `ni`, `ri` and `rj`), in the method's order, false where the two do not
   * touch, or nothing, with nothing changed, where it is not sure. `given` is the two hulls,
   * their places and turns, the two bodies, and the vector the method keeps its axis in.
   */
  convex(...given: unknown[]): number[] | false | undefined
}

// undefined until the host is asked; null for a host with none
let native: Native | null | undefined

function host(core: () => { cannon?: Native } | undefined): Native | null {
  if (native === undefined) {
    try {
      native = core()?.cannon ?? null
    } catch {
      native = null
    }
  }
  return native
}

type Method = (this: unknown, ...args: any[]) => unknown

/**
 * How many times each function here answered natively, and how many it left to the bundle.
 * `whole` is the solves the native code did all of, and those it left to `solve`'s other ways.
 */
export const counts = { sweep: [0, 0], mesh: [0, 0], solve: [0, 0], whole: [0, 0], convex: [0, 0], reset: [0, 0] }

/** What the solver was given, all told: equations, bodies, and the passes it made. */
export const solved = [0, 0, 0]

// the library's own methods, by class and name, as the bundle's classes have them
const owned = new Map<string, unknown>()

/**
 * Told by a class of the bundle that this is the method it gives its objects under this name:
 * the rewrite writes the telling into the class, where it found the method to be the library's.
 */
export function own(name: string, method: unknown): void {
  owned.set(name, method)
}

// the number the native code knows each mesh's octree by: a tree is made once, by `updateTree`
const trees = new WeakMap<object, number>()

/** `SAPBroadphase.collisionPairs(world, pairs1, pairs2)`. */
export function sweep(
  self: any,
  core: () => { cannon?: Native } | undefined,
  inherited: [Method, Method, Method],
  original: Method,
  args: ArrayLike<any>
): unknown {
  const code = host(core)
  if (
    code &&
    !self.useBoundingBoxes &&
    self.needBroadphaseCollision === inherited[0] &&
    self.intersectionTest === inherited[1] &&
    self.doBoundingSphereBroadphase === inherited[2]
  ) {
    // as the method does before it looks through the list
    if (self.dirty) {
      self.sortList()
      self.dirty = false
    }
    if (code.sweep(self.axisList, self.axisIndex, args[1], args[2])) {
      counts.sweep[0] += 1
      return undefined
    }
  }
  counts.sweep[1] += 1
  return original.apply(self, args as any)
}

/**
 * `Narrowphase.sphereTrimesh(sphereShape, trimeshShape, spherePos, trimeshPos, sphereQuat,
 * trimeshQuat, sphereBody, trimeshBody, rsi, rsj, justTest)`. `triangles` is the list the method
 * keeps between calls: it leaves it full when it is only asked whether the two touch, and what
 * is in it is then part of the next answer, so the method's own body runs for both of those.
 */
export function mesh(
  self: any,
  core: () => { cannon?: Native } | undefined,
  _inherited: Method[],
  original: Method,
  args: ArrayLike<any>,
  triangles: unknown[]
): unknown {
  const code = host(core)
  const tree = args[1]?.tree
  if (code && !args[10] && triangles.length === 0 && typeof tree === 'object' && tree !== null) {
    let known = trees.get(tree)
    if (known === undefined) {
      known = code.tree(tree)
      trees.set(tree, known)
    }
    const found =
      known < 0 ? undefined : code.mesh(known, args[0], args[1], args[2], args[3], args[5], args[6], args[7])
    if (found) {
      for (let at = 0; at < found.length; at += 9) {
        const contact = self.createContactEquation(args[6], args[7], args[0], args[1], args[8], args[9])
        contact.ni.x = found[at]
        contact.ni.y = found[at + 1]
        contact.ni.z = found[at + 2]
        contact.ri.x = found[at + 3]
        contact.ri.y = found[at + 4]
        contact.ri.z = found[at + 5]
        contact.rj.x = found[at + 6]
        contact.rj.y = found[at + 7]
        contact.rj.z = found[at + 8]
        self.result.push(contact)
        self.createFrictionEquationsFromContact(contact, self.frictionResult)
      }
      counts.mesh[0] += 1
      return undefined
    }
  }
  counts.mesh[1] += 1
  return original.apply(self, args as any)
}

// what the library's own code calls on each body and each equation around its passes, as the
// bundle's classes have them, once every one is told of: null where one is not
const aroundThePasses = [
  'Body.updateSolveMassProperties',
  'ContactEquation.computeB',
  'FrictionEquation.computeB',
  'Equation.computeC',
  'Equation.computeGiMf',
  'Equation.computeGW',
  'Equation.computeGiMGt'
]
let around: unknown[] | null | undefined

/**
 * `GSSolver.solve(dt, world)`. The native code does the whole of it for a world whose every
 * equation is a contact's or a friction's, with the library's methods, and whose bodies and
 * equations keep their numbers as the library made them: it says so, having changed nothing,
 * where it is not sure. (`invCs`, `Bs` and `lambda`, the lists the method keeps its working
 * numbers in, are then left as they were: the method fills them before it reads them.)
 *
 * Otherwise what the method does before and after its passes over the equations is done here
 * as the method does it, by the bodies' and the equations' own methods, so an equation of any
 * kind is still worked out by its own code. The passes are the native code's when every
 * equation's `computeGWlambda` and `addToWlambda` are the library's, and the method's own loop
 * otherwise.
 */
export function solve(
  self: any,
  core: () => { cannon?: Native } | undefined,
  _inherited: Method[],
  original: Method,
  args: ArrayLike<any>,
  invCs: number[],
  Bs: number[],
  lambda: number[]
): unknown {
  const code = host(core)
  const computeGWlambda = owned.get('Equation.computeGWlambda')
  const addToWlambda = owned.get('Equation.addToWlambda')
  if (!code || !code.solve || !computeGWlambda || !addToWlambda) {
    counts.solve[1] += 1
    return original.apply(self, args as any)
  }
  const h = args[0]
  const world = args[1]
  let iter = 0
  const maxIter = self.iterations
  const tolSquared = self.tolerance * self.tolerance
  const equations = self.equations
  const Neq = equations.length
  const bodies = world.bodies
  const Nbodies = bodies.length

  if (Neq !== 0 && code.whole) {
    if (around === undefined) {
      const all = aroundThePasses.map((name) => owned.get(name))
      around = all.every((method) => method) ? all : null
    }
    if (around) {
      const passes = code.whole(
        bodies,
        equations,
        h,
        maxIter,
        tolSquared,
        around[0],
        around[1],
        around[2],
        around[3],
        around[4],
        around[5],
        around[6],
        computeGWlambda,
        addToWlambda
      )
      if (passes >= 0) {
        counts.whole[0] += 1
        solved[0] += Neq
        solved[1] += Nbodies
        solved[2] += passes
        return passes
      }
      counts.whole[1] += 1
    }
  }

  if (Neq !== 0) {
    for (let i = 0; i !== Nbodies; i++) {
      bodies[i].updateSolveMassProperties()
    }
  }

  invCs.length = Neq
  Bs.length = Neq
  lambda.length = Neq
  for (let i = 0; i !== Neq; i++) {
    const c = equations[i]
    lambda[i] = 0.0
    Bs[i] = c.computeB(h)
    invCs[i] = 1.0 / c.computeC()
  }

  if (Neq !== 0) {
    for (let i = 0; i !== Nbodies; i++) {
      const b = bodies[i]
      b.vlambda.set(0, 0, 0)
      b.wlambda.set(0, 0, 0)
    }

    const invDt = 1 / h
    const passes = code.solve(equations, Bs, invCs, lambda, maxIter, tolSquared, invDt, computeGWlambda, addToWlambda)
    if (passes >= 0) {
      counts.solve[0] += 1
      solved[0] += Neq
      solved[1] += Nbodies
      solved[2] += passes
      iter = passes
    } else {
      counts.solve[1] += 1
      for (iter = 0; iter !== maxIter; iter++) {
        let deltalambdaTot = 0.0
        for (let j = 0; j !== Neq; j++) {
          const c = equations[j]
          const B = Bs[j]
          const invC = invCs[j]
          const lambdaj = lambda[j]
          const GWlambda = c.computeGWlambda()
          let deltalambda = invC * (B - GWlambda - c.eps * lambdaj)
          if (lambdaj + deltalambda < c.minForce) {
            deltalambda = c.minForce - lambdaj
          } else if (lambdaj + deltalambda > c.maxForce) {
            deltalambda = c.maxForce - lambdaj
          }
          lambda[j] += deltalambda
          deltalambdaTot += deltalambda > 0.0 ? deltalambda : -deltalambda
          c.addToWlambda(deltalambda)
        }
        if (deltalambdaTot * deltalambdaTot < tolSquared) {
          break
        }
      }
    }

    for (let i = 0; i !== Nbodies; i++) {
      const b = bodies[i]
      const v = b.velocity
      const w = b.angularVelocity
      b.vlambda.vmul(b.linearFactor, b.vlambda)
      v.vadd(b.vlambda, v)
      b.wlambda.vmul(b.angularFactor, b.wlambda)
      w.vadd(b.wlambda, w)
    }

    if (passes < 0) {
      let l = equations.length
      while (l--) {
        equations[l].multiplier = lambda[l] * invDt
      }
    }
  }

  return iter
}

// the methods of a hull whose work the native code does: a hull that has another for one of
// them is the bundle's to work out
const ofAHull = [
  'findSeparatingAxis',
  'testSepAxis',
  'clipAgainstHull',
  'clipFaceAgainstHull',
  'clipFaceAgainstPlane',
  'getPlaneConstantOfFace'
]
// those methods as the bundle's class has them, once every one is told of: null where one is not
let hulls: unknown[] | null | undefined

/**
 * `Narrowphase.convexConvex(si, sj, xi, xj, qi, qj, bi, bj, rsi, rsj, justTest, faceListA,
 * faceListB)`. `sepAxis` is the vector the method keeps the axis it found in. The contacts are
 * made here as the method makes them, by the narrowphase's own methods, from the numbers the
 * native code worked out.
 */
export function convex(
  self: any,
  core: () => { cannon?: Native } | undefined,
  _inherited: Method[],
  original: Method,
  args: ArrayLike<any>,
  sepAxis: unknown
): unknown {
  const code = host(core)
  if (hulls === undefined) {
    const all = ofAHull.map((name) => owned.get(`ConvexPolyhedron.${name}`))
    hulls = all.every((method) => method) ? all : null
  }
  const si = args[0]
  let own = !!code && !!code.convex && !!hulls && !args[11] && !args[12] && typeof si === 'object' && si !== null
  for (let at = 0; own && at < ofAHull.length; at++) {
    own = si[ofAHull[at]] === hulls![at]
  }
  const found = own
    ? code!.convex(si, args[1], args[2], args[3], args[4], args[5], args[6], args[7], sepAxis)
    : undefined
  if (found === undefined) {
    counts.convex[1] += 1
    return original.apply(self, args as any)
  }
  counts.convex[0] += 1
  if (found === false) {
    return undefined
  }
  if (args[10]) {
    return true
  }
  let numContacts = 0
  for (let at = 0; at < found.length; at += 9) {
    const r = self.createContactEquation(args[6], args[7], si, args[1], args[8], args[9])
    const ni = r.ni
    const ri = r.ri
    const rj = r.rj
    ni.x = found[at]
    ni.y = found[at + 1]
    ni.z = found[at + 2]
    ri.x = found[at + 3]
    ri.y = found[at + 4]
    ri.z = found[at + 5]
    rj.x = found[at + 6]
    rj.y = found[at + 7]
    rj.z = found[at + 8]
    self.result.push(r)
    numContacts++
    if (!self.enableFrictionReduction) {
      self.createFrictionEquationsFromContact(r, self.frictionResult)
    }
  }
  if (self.enableFrictionReduction && numContacts) {
    self.createFrictionFromAverage(numContacts)
  }
  return undefined
}

// the engine's own, as they are when this library is read: before any of the scene's code runs
const isArray = Array.isArray
const fill = Array.prototype.fill

/**
 * `ArrayCollisionMatrix.reset()`: every entry of the matrix set to 0, which the method does an
 * entry at a time, on every step, for a matrix of an entry to every pair of bodies. The engine's
 * own `fill` sets the same entries to the same value in the same order, and no native code is
 * needed for it. The method's own body runs where the matrix is not an array.
 */
export function reset(
  self: any,
  _core: () => { cannon?: Native } | undefined,
  _inherited: Method[],
  original: Method,
  args: ArrayLike<any>
): unknown {
  const matrix = self.matrix
  if (isArray(matrix)) {
    fill.call(matrix, 0)
    counts.reset[0] += 1
    return undefined
  }
  counts.reset[1] += 1
  return original.apply(self, args as any)
}
