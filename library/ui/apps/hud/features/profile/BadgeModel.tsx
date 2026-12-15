// The passport's big badge: the badges service's 3D textures (base colour, normal, and
// height/roughness/metallic) on a 10-unit plane 10 units in front of a 37° camera, lit by one
// point light (intensity 50, range 10) 3 units below and 5 in front of the camera, with parallax
// occlusion mapping (amplitude 5, 20 steps). The light stays put while the badge moves, so its
// shading changes as it turns, which a flat picture with its lighting baked in cannot do.
// While unlocked it floats: a 3.98 s loop that rises 0.5 units and turns from -10° to 0° about
// its vertical axis; locked, or with reduced motion, it rests at the loop's start. A spinner
// holds its place while the textures load; the flat picture is only the fallback, where WebGL2
// is missing, a texture fails (including one served without CORS) or the context is lost.
import { Spinner, useMediaQuery } from '@dcl/one-ui'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { BadgeTextures3d } from '@explorer-core/engine/protocol'
import { subscribeHudScale } from '@explorer-core/lib/hudScale'

/** The idle loop's length in seconds. */
export const IDLE_LOOP_S = 3.9833333

// Keys with flat tangents: a cubic Hermite with zero slopes, i.e. smoothstep between keys.
function keyed(t: number, keys: ReadonlyArray<readonly [number, number]>): number {
  for (let i = 1; i < keys.length; i++) {
    const [t1, v1] = keys[i]
    const [t0, v0] = keys[i - 1]
    if (t <= t1) {
      const s = (t - t0) / (t1 - t0)
      return v0 + (v1 - v0) * s * s * (3 - 2 * s)
    }
  }
  return keys[keys.length - 1][1]
}

/** The badge's rise (units) and turn (degrees about its vertical axis) `seconds` into the idle loop. */
export function badgePose(seconds: number): { rise: number; turnDeg: number } {
  const t = ((seconds % IDLE_LOOP_S) + IDLE_LOOP_S) % IDLE_LOOP_S
  return {
    rise: keyed(t, [[0, 0], [2, 0.5], [IDLE_LOOP_S, 0]]),
    turnDeg: keyed(t, [[0, -10], [2.5, 0], [IDLE_LOOP_S, -10]])
  }
}

const VERTEX = `#version 300 es
in vec2 corner;
uniform mat3 rot;
uniform vec3 origin;
uniform vec4 proj;
out vec3 pos;
out vec2 uv;
void main() {
  uv = corner * 0.5 + 0.5;
  // The plane is 10 units square, facing the camera; camera space is left-handed (x right, y up, z ahead).
  pos = origin + rot * vec3(corner * 5.0, 0.0);
  gl_Position = vec4(pos.x * proj.x, pos.y * proj.x, pos.z * proj.y + proj.z, pos.z);
}`

// A physically based metallic BRDF for one point light, with a fixed ambient and environment.
const FRAGMENT = `#version 300 es
precision highp float;
in vec3 pos;
in vec2 uv;
uniform sampler2D baseColor;
uniform sampler2D normalMap;
uniform sampler2D hrm;
uniform vec3 tangent;
uniform vec3 bitangent;
uniform vec3 normal;
out vec4 color;
const vec3 LIGHT = vec3(0.0, -3.0, 5.0);
const float INTENSITY = 50.0;
const float RANGE = 10.0;
const float POM_SCALE = 0.05;
const float POM_STEPS = 20.0;
void main() {
  vec3 v = normalize(-pos);
  vec3 vts = vec3(dot(v, tangent), dot(v, bitangent), dot(v, normal));
  vec2 dx = dFdx(uv), dy = dFdy(uv);
  // Parallax occlusion: step into the height field (R, 1 at the surface) until it is reached.
  vec2 delta = vts.xy / max(vts.z, 0.05) * POM_SCALE / POM_STEPS;
  float layer = 1.0 / POM_STEPS;
  vec2 cur = uv;
  float depth = 0.0;
  float surface = 1.0 - textureGrad(hrm, cur, dx, dy).r;
  float prevSurface = surface;
  for (int i = 0; i < int(POM_STEPS); i++) {
    if (depth >= surface) break;
    cur -= delta;
    depth += layer;
    prevSurface = surface;
    surface = 1.0 - textureGrad(hrm, cur, dx, dy).r;
  }
  float after = surface - depth;
  float before = prevSurface - (depth - layer);
  float w = after / (after - before);
  vec2 puv = mix(cur, cur + delta, clamp(w, 0.0, 1.0));

  // The base colour is stored premultiplied, so filtering never blends in the black of its
  // transparent texels; undo that, then decode its sRGB.
  vec4 base = textureGrad(baseColor, puv, dx, dy);
  vec3 encoded = base.a > 0.0 ? clamp(base.rgb / base.a, 0.0, 1.0) : vec3(0.0);
  vec3 albedo = mix(encoded / 12.92, pow((encoded + 0.055) / 1.055, vec3(2.4)), step(0.04045, encoded));
  vec3 packed = textureGrad(hrm, puv, dx, dy).rgb;
  vec2 nxy = textureGrad(normalMap, puv, dx, dy).rg * 2.0 - 1.0;
  vec3 n = normalize(tangent * nxy.x + bitangent * nxy.y + normal * sqrt(max(0.0, 1.0 - dot(nxy, nxy))));

  float metallic = packed.b;
  float smoothness = 1.0 - packed.g;
  float oneMinusReflectivity = 0.96 * (1.0 - metallic);
  vec3 diffuse = albedo * oneMinusReflectivity;
  vec3 specular = mix(vec3(0.04), albedo, metallic);
  float perceptual = 1.0 - smoothness;
  float roughness = max(perceptual * perceptual, 0.0078125);
  float roughness2 = max(roughness * roughness, 6.103515625e-5);

  vec3 toLight = LIGHT - pos;
  float d2 = dot(toLight, toLight);
  vec3 l = toLight * inversesqrt(d2);
  float f = d2 / (RANGE * RANGE);
  float smoothFalloff = clamp(1.0 - f * f, 0.0, 1.0);
  float attenuation = smoothFalloff * smoothFalloff / d2;
  float nl = clamp(dot(n, l), 0.0, 1.0);
  vec3 h = normalize(l + v);
  float nh = clamp(dot(n, h), 0.0, 1.0);
  float lh = clamp(dot(l, h), 0.0, 1.0);
  float dTerm = nh * nh * (roughness2 - 1.0) + 1.00001;
  float specTerm = roughness2 / (dTerm * dTerm * max(0.1, lh * lh) * (roughness * 4.0 + 2.0));
  vec3 lit = (diffuse + specular * specTerm) * INTENSITY * attenuation * nl;

  // No probe to read: a soft studio gradient stands in for the world's ambient and reflections.
  vec3 r = reflect(-v, n);
  vec3 env = mix(vec3(0.12), vec3(0.55), clamp(r.y * 0.5 + 0.5, 0.0, 1.0));
  float nv = clamp(dot(n, v), 0.0, 1.0);
  float fresnel = pow(1.0 - nv, 4.0);
  float grazing = clamp(smoothness + 1.0 - oneMinusReflectivity, 0.0, 1.0);
  vec3 indirect = diffuse * vec3(0.3) + env * mix(specular, vec3(grazing), fresnel) / (roughness2 + 1.0);

  vec3 linear = clamp(lit + indirect, 0.0, 1.0);
  vec3 srgb = mix(linear * 12.92, 1.055 * pow(linear, vec3(1.0 / 2.4)) - 0.055, step(0.0031308, linear));
  color = vec4(srgb * base.a, base.a);
}`

const FOV_DEG = 37
const NEAR = 0.3
const FAR = 40
const DISTANCE = 10

function loadImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image()
    img.crossOrigin = 'anonymous'
    img.onload = () => resolve(img)
    img.onerror = () => reject(new Error(`badge texture failed: ${url}`))
    img.src = url
  })
}

function compile(gl: WebGL2RenderingContext, type: number, source: string): WebGLShader {
  const shader = gl.createShader(type)
  if (shader == null) throw new Error('no shader')
  gl.shaderSource(shader, source)
  gl.compileShader(shader)
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(shader) ?? 'shader failed')
  return shader
}

function texture(gl: WebGL2RenderingContext, img: HTMLImageElement, premultiply: boolean): WebGLTexture {
  const tex = gl.createTexture()
  if (tex == null) throw new Error('no texture')
  gl.bindTexture(gl.TEXTURE_2D, tex)
  gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true)
  gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, premultiply)
  gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.NONE)
  // Throws a SecurityError for a texture served without CORS: the caller keeps the picture.
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, gl.RGBA, gl.UNSIGNED_BYTE, img)
  gl.generateMipmap(gl.TEXTURE_2D)
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR)
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR)
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE)
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE)
  return tex
}

type Renderer = { fit: () => void; draw: (seconds: number) => void; dispose: () => void }

function createRenderer(canvas: HTMLCanvasElement, images: [HTMLImageElement, HTMLImageElement, HTMLImageElement]): Renderer {
  const gl = canvas.getContext('webgl2', { premultipliedAlpha: true, antialias: true })
  if (gl == null) throw new Error('no webgl2')
  const program = gl.createProgram()
  gl.attachShader(program, compile(gl, gl.VERTEX_SHADER, VERTEX))
  gl.attachShader(program, compile(gl, gl.FRAGMENT_SHADER, FRAGMENT))
  gl.linkProgram(program)
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program) ?? 'link failed')
  gl.useProgram(program)

  const quad = gl.createBuffer()
  gl.bindBuffer(gl.ARRAY_BUFFER, quad)
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW)
  const corner = gl.getAttribLocation(program, 'corner')
  gl.enableVertexAttribArray(corner)
  gl.vertexAttribPointer(corner, 2, gl.FLOAT, false, 0, 0)

  const textures = [texture(gl, images[0], true), texture(gl, images[1], false), texture(gl, images[2], false)]
  ;['baseColor', 'normalMap', 'hrm'].forEach((name, i) => {
    gl.activeTexture(gl.TEXTURE0 + i)
    gl.bindTexture(gl.TEXTURE_2D, textures[i])
    gl.uniform1i(gl.getUniformLocation(program, name), i)
  })

  const focal = 1 / Math.tan((FOV_DEG * Math.PI) / 360)
  gl.uniform4f(gl.getUniformLocation(program, 'proj'), focal, (FAR + NEAR) / (FAR - NEAR), (-2 * FAR * NEAR) / (FAR - NEAR), 0)
  const at = {
    rot: gl.getUniformLocation(program, 'rot'),
    origin: gl.getUniformLocation(program, 'origin'),
    tangent: gl.getUniformLocation(program, 'tangent'),
    bitangent: gl.getUniformLocation(program, 'bitangent'),
    normal: gl.getUniformLocation(program, 'normal')
  }

  return {
    fit() {
      // The drawn box, with the HUD's scale transform in it, in device pixels (at most 2 per CSS pixel).
      const box = canvas.getBoundingClientRect()
      const size = Math.round(Math.max(box.width, box.height) * Math.min(window.devicePixelRatio || 1, 2))
      if (size > 0 && canvas.width !== size) {
        canvas.width = size
        canvas.height = size
      }
    },
    draw(seconds) {
      gl.viewport(0, 0, canvas.width, canvas.height)
      const { rise, turnDeg } = badgePose(seconds)
      // A left-handed turn about y: x' = x cos + z sin, z' = -x sin + z cos.
      const a = (turnDeg * Math.PI) / 180
      const c = Math.cos(a)
      const s = Math.sin(a)
      // Columns: the plane's right (tangent), up (bitangent) and its face's normal toward the camera.
      gl.uniformMatrix3fv(at.rot, false, [c, 0, -s, 0, 1, 0, -s, 0, -c])
      gl.uniform3f(at.origin, 0, rise, DISTANCE)
      gl.uniform3f(at.tangent, c, 0, -s)
      gl.uniform3f(at.bitangent, 0, 1, 0)
      gl.uniform3f(at.normal, -s, 0, -c)
      gl.clearColor(0, 0, 0, 0)
      gl.clear(gl.COLOR_BUFFER_BIT)
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4)
    },
    dispose() {
      textures.forEach((t) => gl.deleteTexture(t))
      gl.deleteBuffer(quad)
      gl.deleteProgram(program)
      gl.getExtension('WEBGL_lose_context')?.loseContext()
    }
  }
}

let webgl2: boolean | undefined
/** Whether this page can draw the badge at all, asked once, before any texture is fetched. jsdom has no
 *  WebGL, and a browser with the GPU and software rendering turned off (the desktop app's) creates no context. */
function canDraw(): boolean {
  if (webgl2 === undefined) {
    const gl = typeof WebGL2RenderingContext === 'undefined' ? null : document.createElement('canvas').getContext('webgl2')
    webgl2 = gl != null
    gl?.getExtension('WEBGL_lose_context')?.loseContext()
  }
  return webgl2
}

/** `children` is the flat picture, shown only where the model cannot be drawn. `textures` undefined:
 *  they are still on their way (a tiered badge's come with its tiers), so the spinner holds the place. */
export function BadgeModel({ textures, still, alt, children }: { textures: BadgeTextures3d | undefined; still: boolean; alt: string; children: React.ReactNode }): React.JSX.Element {
  // A fresh canvas for each badge: a disposed one keeps its lost context and cannot draw again.
  const key = textures == null ? '' : `${textures.baseColor} ${textures.normal} ${textures.hrm}`
  return (
    <ModelCanvas key={key} textures={textures} still={still} alt={alt}>
      {children}
    </ModelCanvas>
  )
}

function ModelCanvas({ textures, still, alt, children }: { textures: BadgeTextures3d | undefined; still: boolean; alt: string; children: React.ReactNode }): React.JSX.Element {
  const canvasRef = useRef<HTMLCanvasElement>(null)
  const rendererRef = useRef<Renderer | undefined>(undefined)
  const [state, setState] = useState<'loading' | 'drawn' | 'failed'>(() => (canDraw() ? 'loading' : 'failed'))
  const reducedMotion = useMediaQuery('(prefers-reduced-motion: reduce)')
  const { baseColor, normal, hrm } = textures ?? {}

  // Load the textures and build the renderer; drawing waits until the canvas is shown.
  useEffect(() => {
    const canvas = canvasRef.current
    if (canvas == null || baseColor == null || normal == null || hrm == null || !canDraw()) return
    let cancelled = false
    // A context the browser takes back (a GPU reset, too many contexts) draws nothing again: show the picture.
    const lost = (): void => { if (!cancelled) setState('failed') }
    canvas.addEventListener('webglcontextlost', lost)
    Promise.all([loadImage(baseColor), loadImage(normal), loadImage(hrm)])
      .then((images) => {
        if (cancelled) return
        rendererRef.current = createRenderer(canvas, images)
        setState('drawn')
      })
      .catch((err: unknown) => {
        // A texture that would not load, or a context or shader that would not build: the flat picture stands in.
        console.warn('[badge model] showing the picture instead', err)
        canvas.getContext('webgl2')?.getExtension('WEBGL_lose_context')?.loseContext()
        if (!cancelled) setState('failed')
      })
    return () => {
      cancelled = true
      canvas.removeEventListener('webglcontextlost', lost)
      rendererRef.current?.dispose()
      rendererRef.current = undefined
    }
  }, [baseColor, normal, hrm])

  // Draw once the canvas is shown, before it paints, so it is sized from its real box; draw again
  // whenever that box changes (resizing the canvas clears it), and every frame while it floats.
  useLayoutEffect(() => {
    const canvas = canvasRef.current
    const renderer = rendererRef.current
    if (state !== 'drawn' || canvas == null || renderer == null) return
    const moving = !still && !reducedMotion
    let seconds = 0
    let frame = 0
    const draw = (): void => renderer.draw(seconds)
    // Measured only when the box can change: resizing the canvas clears it, so draw again at once.
    const fit = (): void => {
      renderer.fit()
      draw()
    }
    fit()
    const observer = typeof ResizeObserver === 'undefined' ? undefined : new ResizeObserver(fit)
    observer?.observe(canvas)
    // The HUD's scale is a transform, which a ResizeObserver does not see, and it is written a frame
    // after the window's resize, so redraw once it has been applied. A change of the pixel ratio
    // alone leaves the scale as it is, and comes with a resize.
    const unsubscribe = subscribeHudScale(fit)
    window.addEventListener('resize', fit)
    if (moving) {
      const start = performance.now()
      const tick = (now: number): void => {
        seconds = (now - start) / 1000
        draw()
        frame = requestAnimationFrame(tick)
      }
      frame = requestAnimationFrame(tick)
    }
    return () => {
      cancelAnimationFrame(frame)
      observer?.disconnect()
      unsubscribe()
      window.removeEventListener('resize', fit)
    }
  }, [state, still, reducedMotion])

  return (
    <>
      <canvas ref={canvasRef} hidden={state !== 'drawn'} role="img" aria-label={alt} data-badge-model="" />
      {state === 'loading' && <Spinner variant="thin" size={70} />}
      {state === 'failed' && children}
    </>
  )
}
