"""Build the blender-mesh demo scene: a snowy Christmas night. A decorated
tree with twinkling lights and a spinning star, presents, falling snow, pine
trees and a cabin with warm windows; behind them snowy mountains, a starry
sky and a full moon, with Santa's sleigh flying across it. Seen by a slowly
orbiting camera.

    blender -b --factory-startup --python demo/christmas.py -- out.blend

Animated only with keyframes and geometry nodes (no drivers or scripts),
because blender-mesh workers open scenes with --disable-autoexec.
"""

import math
import random
import sys

import bpy
from mathutils import Vector

FRAMES = 120  # 5 s at 24 fps; snow, twinkle and star repeat over this
SEED = 12

out = sys.argv[sys.argv.index("--") + 1] if "--" in sys.argv else "christmas.blend"
rng = random.Random(SEED)

for obj in list(bpy.data.objects):
    bpy.data.objects.remove(obj, do_unlink=True)
scene = bpy.context.scene
scene.frame_start, scene.frame_end = 1, FRAMES
scene.render.fps = 24

# ------------------------------------------------------------------ render
scene.render.engine = "CYCLES"
scene.cycles.device = "GPU"
scene.cycles.samples = 32
scene.cycles.use_denoising = True
scene.cycles.max_bounces = 4
scene.cycles.diffuse_bounces = 2
scene.cycles.glossy_bounces = 2
scene.cycles.transmission_bounces = 2
scene.cycles.transparent_max_bounces = 4
scene.render.resolution_x, scene.render.resolution_y = 1920, 1080
scene.render.resolution_percentage = 100
scene.view_settings.view_transform = "AgX"
try:
    scene.view_settings.look = "AgX - Medium High Contrast"
except TypeError:
    pass

world = bpy.data.worlds.get("World") or bpy.data.worlds.new("World")
scene.world = world
world.use_nodes = True
wn, wl = world.node_tree.nodes, world.node_tree.links
wn.clear()
coord = wn.new("ShaderNodeTexCoord")
wsep = wn.new("ShaderNodeSeparateXYZ")
wl.new(coord.outputs["Generated"], wsep.inputs[0])
ramp = wn.new("ShaderNodeValToRGB")  # sky: lighter at the horizon
ramp.color_ramp.elements[0].position = 0.0
ramp.color_ramp.elements[0].color = (0.035, 0.055, 0.15, 1)
ramp.color_ramp.elements[1].position = 0.45
ramp.color_ramp.elements[1].color = (0.004, 0.008, 0.028, 1)
wl.new(wsep.outputs["Z"], ramp.inputs["Fac"])
sky = wn.new("ShaderNodeBackground")
wl.new(ramp.outputs["Color"], sky.inputs["Color"])

# Stars: a Voronoi point in some cells, brighter in a few.
vor = wn.new("ShaderNodeTexVoronoi")
vor.inputs["Scale"].default_value = 140
wl.new(coord.outputs["Generated"], vor.inputs["Vector"])
dot = wn.new("ShaderNodeMapRange")
dot.inputs["From Min"].default_value = 0.0
dot.inputs["From Max"].default_value = 0.11
dot.inputs["To Min"].default_value = 1.0
dot.inputs["To Max"].default_value = 0.0
wl.new(vor.outputs["Distance"], dot.inputs["Value"])
rnd = wn.new("ShaderNodeSeparateColor")
wl.new(vor.outputs["Color"], rnd.inputs[0])


def wmath(op, a, b):
    m = wn.new("ShaderNodeMath")
    m.operation = op
    for i, v in ((0, a), (1, b)):
        if isinstance(v, (int, float)):
            m.inputs[i].default_value = v
        else:
            wl.new(v, m.inputs[i])
    return m.outputs[0]


lit = wmath("GREATER_THAN", rnd.outputs[0], 0.72)          # ~28% of cells hold a star
bright = wmath("POWER", rnd.outputs[1], 3.0)                # most stars dim, a few bright
above = wmath("GREATER_THAN", wsep.outputs["Z"], 0.02)      # none below the horizon
star = wmath("MULTIPLY", wmath("MULTIPLY", wmath("POWER", dot.outputs["Result"], 2.0), lit),
             wmath("MULTIPLY", above, wmath("ADD", wmath("MULTIPLY", bright, 30.0), 4.0)))
stars = wn.new("ShaderNodeBackground")
stars.inputs["Color"].default_value = (0.85, 0.9, 1.0, 1)
wl.new(star, stars.inputs["Strength"])
both = wn.new("ShaderNodeAddShader")
wl.new(sky.outputs[0], both.inputs[0])
wl.new(stars.outputs[0], both.inputs[1])
wout = wn.new("ShaderNodeOutputWorld")
wl.new(both.outputs[0], wout.inputs["Surface"])


# ------------------------------------------------------------------ helpers
def principled(name, color, rough=0.5, metal=0.0):
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    b = mat.node_tree.nodes["Principled BSDF"]
    b.inputs["Base Color"].default_value = (*color, 1)
    b.inputs["Roughness"].default_value = rough
    b.inputs["Metallic"].default_value = metal
    return mat


def emission(name, color, strength):
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    nodes = mat.node_tree.nodes
    nodes.clear()
    em = nodes.new("ShaderNodeEmission")
    em.name = "Emission"
    em.inputs["Color"].default_value = (*color, 1)
    em.inputs["Strength"].default_value = strength
    outp = nodes.new("ShaderNodeOutputMaterial")
    mat.node_tree.links.new(em.outputs[0], outp.inputs["Surface"])
    return mat


HAZE = (0.035, 0.055, 0.14)


def hazy(mat, start=18.0, full=140.0, most=0.85):
    """Fade a material into the night haze with distance from the camera."""
    nt = mat.node_tree
    out_node = next(n for n in nt.nodes if n.type == "OUTPUT_MATERIAL")
    surface = out_node.inputs["Surface"].links[0].from_socket
    cam = nt.nodes.new("ShaderNodeCameraData")
    fade = nt.nodes.new("ShaderNodeMapRange")
    fade.inputs["From Min"].default_value = start
    fade.inputs["From Max"].default_value = full
    fade.inputs["To Max"].default_value = most
    nt.links.new(cam.outputs["View Distance"], fade.inputs["Value"])
    glow = nt.nodes.new("ShaderNodeEmission")
    glow.inputs["Color"].default_value = (*HAZE, 1)
    mix = nt.nodes.new("ShaderNodeMixShader")
    nt.links.new(fade.outputs["Result"], mix.inputs["Fac"])
    nt.links.new(surface, mix.inputs[1])
    nt.links.new(glow.outputs[0], mix.inputs[2])
    nt.links.new(mix.outputs[0], out_node.inputs["Surface"])
    return mat


def add(obj_op, name, mat=None, smooth=False, **kw):
    obj_op(**kw)
    obj = bpy.context.object
    obj.name = name
    if mat:
        obj.data.materials.append(mat)
    if smooth:
        bpy.ops.object.shade_smooth()
    return obj


def linear(id_data):
    """Make every keyframe of an ID (object or node tree) linear."""
    action = id_data.animation_data.action
    curves = getattr(action, "fcurves", None)
    if curves is None:  # Blender 5 layered actions
        curves = [fc for layer in action.layers for strip in layer.strips
                  for bag in strip.channelbags for fc in bag.fcurves]
    for fc in curves:
        for kp in fc.keyframe_points:
            kp.interpolation = "LINEAR"


# ------------------------------------------------------------------ materials
# All textures are procedural, so the .blend needs no image files on workers.
class Tex:
    """Small helper to add texture nodes to a Principled material."""

    def __init__(self, mat, stretch=(1, 1, 1)):
        self.n, self.l = mat.node_tree.nodes, mat.node_tree.links
        self.bsdf = self.n.get("Principled BSDF")
        tc = self.n.new("ShaderNodeTexCoord")
        mp = self.n.new("ShaderNodeMapping")
        mp.inputs["Scale"].default_value = stretch
        self.l.new(tc.outputs["Object"], mp.inputs["Vector"])
        self.co = mp.outputs[0]

    def noise(self, scale, detail=5):
        t = self.n.new("ShaderNodeTexNoise")
        t.inputs["Scale"].default_value = scale
        t.inputs["Detail"].default_value = detail
        self.l.new(self.co, t.inputs["Vector"])
        return t.outputs["Fac"]

    def voronoi(self, scale, randomness=1.0):
        t = self.n.new("ShaderNodeTexVoronoi")
        t.inputs["Scale"].default_value = scale
        t.inputs["Randomness"].default_value = randomness
        self.l.new(self.co, t.inputs["Vector"])
        return t

    def wave(self, scale, direction="X", distortion=0.0):
        t = self.n.new("ShaderNodeTexWave")
        t.bands_direction = direction
        t.inputs["Scale"].default_value = scale
        t.inputs["Distortion"].default_value = distortion
        t.inputs["Detail"].default_value = 3
        self.l.new(self.co, t.inputs["Vector"])
        return t.outputs["Fac"]

    def math(self, op, a, b=0.0):
        m = self.n.new("ShaderNodeMath")
        m.operation = op
        for sock_, v in zip(m.inputs, (a, b)):
            if isinstance(v, (int, float)):
                sock_.default_value = v
            else:
                self.l.new(v, sock_)
        return m.outputs[0]

    def ramp(self, fac, *stops):
        t = self.n.new("ShaderNodeValToRGB")
        els = t.color_ramp.elements
        while len(els) < len(stops):
            els.new(0.5)
        for e, (at, c) in zip(els, stops):
            e.position = at
            e.color = (*c, 1) if isinstance(c, tuple) else (c, c, c, 1)
        self.l.new(fac, t.inputs["Fac"])
        return t.outputs["Color"]

    def color(self, socket):
        self.l.new(socket, self.bsdf.inputs["Base Color"])
        return self

    def bump(self, height, strength=0.5, distance=0.05):
        b = self.n.new("ShaderNodeBump")
        b.inputs["Strength"].default_value = strength
        b.inputs["Distance"].default_value = distance
        self.l.new(height, b.inputs["Height"])
        if self.bsdf:
            self.l.new(b.outputs[0], self.bsdf.inputs["Normal"])
        return b.outputs[0]


def grainy(name, dark, light, scale, rough=0.7, metal=0.0, bump=0.4, distance=0.03, stretch=(1, 1, 1)):
    """A material mottled between two colours, with matching bumps."""
    mat = principled(name, light, rough, metal)
    t = Tex(mat, stretch)
    n = t.noise(scale)
    t.color(t.ramp(n, (0.35, dark), (0.65, light))).bump(n, bump, distance)
    return mat


def snow_material():
    mat = principled("Snow", (0.85, 0.9, 1.0), rough=0.5)
    t = Tex(mat)
    soft, fine = t.noise(1.3), t.noise(22, 3)
    t.color(t.ramp(soft, (0.3, (0.62, 0.72, 0.92)), (0.7, (0.93, 0.95, 1.0))))
    t.bump(t.math("ADD", soft, t.math("MULTIPLY", fine, 0.18)), 0.7, 0.16)
    return mat


def fir_material(name, dark, light, snow_amount):
    """Needles that vary one by one, with snow lying on parts of the tree."""
    mat = principled(name, light, rough=0.65)
    t = Tex(mat)
    geo = t.n.new("ShaderNodeNewGeometry")
    green = t.ramp(geo.outputs["Random Per Island"], (0.0, dark), (1.0, light))
    patches = t.ramp(t.noise(2.6, 4), (0.62 - snow_amount, 0.0), (0.72 - snow_amount, 1.0))
    mix = t.n.new("ShaderNodeMix")
    mix.data_type = "RGBA"
    by_type = [i for i in mix.inputs if i.type == "RGBA"]
    t.l.new(patches, mix.inputs[0])
    t.l.new(green, by_type[0])
    by_type[1].default_value = (0.8, 0.87, 1.0, 1)
    t.color(next(o for o in mix.outputs if o.type == "RGBA"))
    return mat


def wrapping(name, base, accent, pattern):
    mat = principled(name, base, rough=0.35)
    t = Tex(mat)
    if pattern == "stripes":
        f = t.wave(1.6, "DIAGONAL")
        color = t.ramp(f, (0.48, base), (0.52, accent))
    elif pattern == "candy":
        f = t.wave(1.1, "X")
        color = t.ramp(f, (0.68, base), (0.72, accent))
    else:  # dots / confetti
        v = t.voronoi(7, 0.25 if pattern == "dots" else 1.0)
        color = t.ramp(v.outputs["Distance"], (0.27, accent), (0.31, base))
    t.color(color).bump(t.noise(9), 0.12, 0.02)
    return mat


def ornament(name, color, style):
    mat = principled(name, color, rough=0.14, metal=1.0)
    t = Tex(mat)
    if style == "glitter":
        v = t.voronoi(75)
        t.bump(t.ramp(v.outputs["Color"], (0, 0.0), (1, 1.0)), 0.8, 0.02)
        mat.node_tree.nodes["Principled BSDF"].inputs["Roughness"].default_value = 0.3
    elif style == "bands":
        t.color(t.ramp(t.wave(5.0, "Z"), (0.6, color), (0.66, (0.9, 0.85, 0.75))))
    return mat


snow_mat = snow_material()
needles = fir_material("Needles", (0.006, 0.05, 0.018), (0.035, 0.17, 0.05), 0.03)
pine_mat = fir_material("Pine", (0.006, 0.035, 0.022), (0.02, 0.085, 0.05), 0.16)
shade_mat = principled("Inner branches", (0.004, 0.02, 0.009), rough=1.0)
bark = grainy("Bark", (0.02, 0.01, 0.006), (0.13, 0.07, 0.04), 9, 0.9, bump=1.0, distance=0.06, stretch=(1, 1, 0.15))
wood = grainy("Logs", (0.05, 0.02, 0.009), (0.22, 0.1, 0.045), 7, 0.75, bump=0.8, stretch=(1, 1, 0.08))
plank = grainy("Planks", (0.03, 0.012, 0.007), (0.1, 0.04, 0.02), 9, 0.7, stretch=(1, 1, 0.1))
stone = grainy("Chimney stone", (0.05, 0.045, 0.045), (0.24, 0.21, 0.2), 5, 0.9, bump=1.0, distance=0.08)
brass = principled("Brass", (0.8, 0.55, 0.2), rough=0.3, metal=1.0)
star_mat = principled("Star", (1.0, 0.62, 0.15), rough=0.25, metal=1.0)
for key, value in (("Emission Color", (1.0, 0.6, 0.16, 1)), ("Emission Strength", 2.6)):
    star_mat.node_tree.nodes["Principled BSDF"].inputs[key].default_value = value

window = emission("Window", (1.0, 0.55, 0.2), 3.2)
wt = Tex(window)  # uneven lamplight behind the glass
wt.l.new(wt.ramp(wt.noise(2.2, 2), (0.3, (0.75, 0.24, 0.05)), (0.7, (1.0, 0.68, 0.3))),
         wt.n["Emission"].inputs["Color"])

ornament_mats = [
    ornament("Red ornament", (0.6, 0.02, 0.02), "plain"),
    ornament("Red glitter ornament", (0.65, 0.03, 0.03), "glitter"),
    ornament("Gold ornament", (0.9, 0.6, 0.15), "glitter"),
    ornament("Banded ornament", (0.6, 0.03, 0.04), "bands"),
    ornament("Silver ornament", (0.8, 0.82, 0.88), "plain"),
]
wrap_mats = [
    wrapping("Red paper", (0.5, 0.015, 0.02), (0.85, 0.8, 0.72), "dots"),
    wrapping("Green paper", (0.015, 0.17, 0.06), (0.75, 0.6, 0.25), "confetti"),
    wrapping("Blue paper", (0.02, 0.06, 0.3), (0.6, 0.72, 0.9), "confetti"),
    wrapping("Candy paper", (0.8, 0.78, 0.74), (0.55, 0.02, 0.02), "stripes"),
]
ribbon = principled("Ribbon", (0.85, 0.55, 0.14), rough=0.3, metal=0.5)
rt = Tex(ribbon)
rt.bump(rt.noise(40, 2), 0.2, 0.01)

# Twinkling string lights: four colours, each pulsing on its own phase.
BULB_COLORS = [(1.0, 0.55, 0.15), (1.0, 0.15, 0.1), (0.2, 0.6, 1.0), (0.3, 1.0, 0.35)]
bulb_mats = []
for i, color in enumerate(BULB_COLORS):
    mat = emission(f"Bulb {i}", color, 12.0)
    strength = mat.node_tree.nodes["Emission"].inputs["Strength"]
    period, offset = 30, i * 7
    for f in range(1, FRAMES + 2, 5):
        t = ((f - 1 + offset) % period) / period
        strength.default_value = 4.0 + 14.0 * (0.5 + 0.5 * math.cos(2 * math.pi * t))
        strength.keyframe_insert("default_value", frame=f)
    bulb_mats.append(mat)

hazy(snow_mat)
hazy(pine_mat)
for m in (wood, plank, stone, shade_mat):
    hazy(m)

# ------------------------------------------------------------------ ground
ground = add(bpy.ops.mesh.primitive_grid_add, "Snow ground", snow_mat, smooth=True,
             x_subdivisions=220, y_subdivisions=220, size=70)
tex = bpy.data.textures.new("Snow drifts", "CLOUDS")
tex.noise_scale = 2.5
disp = ground.modifiers.new("Drifts", "DISPLACE")
disp.texture = tex
disp.strength = 0.35
disp.mid_level = 0.6
bpy.context.view_layer.update()
ground_now = ground.evaluated_get(bpy.context.evaluated_depsgraph_get())


def ground_z(x, y):
    """Height of the drifted snow at a point."""
    hit, where, _, _ = ground_now.ray_cast(Vector((x, y, 10)), Vector((0, 0, -1)))
    return where.z if hit else 0.0



# ------------------------------------------------------------------ the tree
TIERS = [(0.55, 1.75, 1.7), (1.45, 1.45, 1.6), (2.3, 1.15, 1.5), (3.1, 0.85, 1.4), (3.8, 0.55, 1.2)]
TOP = TIERS[-1][0] + TIERS[-1][2]


def tree_radius(z):
    r = 0.0
    for base, radius, height in TIERS:
        if base <= z <= base + height:
            r = max(r, radius * (1 - (z - base) / height))
    return r


add(bpy.ops.mesh.primitive_cylinder_add, "Trunk", bark, radius=0.22, depth=0.8,
    location=(0, 0, 0.35))


def fir(name, tiers, mat, sprigs, needles_each, length, width, seed):
    """A fir built from thousands of needles. Each sprig is a stem lying on the
    surface of a cone tier, with flat needles fanned out along both sides."""
    r_ = random.Random(seed)
    verts, faces = [], []

    def blade(root, tip, side):
        i = len(verts)
        verts.extend((root - side, root + side, tip))
        faces.append((i, i + 1, i + 2))

    areas = [radius * math.hypot(radius, height) for _, radius, height in tiers]
    for (base, radius, height), area in zip(tiers, areas):
        for _k in range(round(sprigs * area / sum(areas))):
            t = 1 - math.sqrt(r_.random())     # even spread over the cone
            if r_.random() < 0.22:
                t = r_.uniform(0, 0.06)        # a fuller, ragged hem
            a = r_.uniform(0, 2 * math.pi)
            out_dir = Vector((math.cos(a), math.sin(a), 0))
            around = Vector((-math.sin(a), math.cos(a), 0))
            down = (out_dir * radius - Vector((0, 0, height))).normalized()
            normal = around.cross(down).normalized()
            if normal.dot(out_dir) < 0:
                normal.negate()
            stem = (down + out_dir * r_.uniform(0.1, 0.7) + around * r_.uniform(-0.45, 0.45)).normalized()
            size = length * r_.uniform(0.7, 1.25)
            rr = radius * (1 - t)
            root = out_dir * rr + Vector((0, 0, base + height * t)) - stem * size * 0.65
            across = stem.cross(normal).normalized()
            blade(root, root + stem * size, across * width * 0.7)
            for q in range(needles_each):
                f = (q + 0.5) / needles_each
                side = 1 if q % 2 else -1
                at = root + stem * size * f
                d = (stem * 0.75 + across * side + normal * r_.uniform(0.0, 0.5)).normalized()
                blade(at, at + d * size * 0.42 * (1.15 - 0.6 * f), stem * width * 0.5)
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(verts, [], faces)
    mesh.materials.append(mat)
    return mesh


def cones(name, tiers, mat, shrink=0.86):
    verts, faces = [], []
    for base, radius, height in tiers:
        i = len(verts)
        verts += [(shrink * radius * math.cos(k * math.pi / 12), shrink * radius * math.sin(k * math.pi / 12),
                   base + 0.06) for k in range(24)] + [(0, 0, base + height * 0.95)]
        faces += [(i + k, i + (k + 1) % 24, i + 24) for k in range(24)] + [tuple(range(i + 23, i - 1, -1))]
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(verts, [], faces)
    mesh.materials.append(mat)
    return mesh


def place(name, mesh, loc=(0, 0, 0), scale=1.0, spin=0.0):
    obj = bpy.data.objects.new(name, mesh)
    obj.location, obj.scale, obj.rotation_euler = loc, (scale,) * 3, (0, 0, spin)
    scene.collection.objects.link(obj)
    return obj


place("Christmas tree", fir("Christmas tree", TIERS, needles, 4200, 26, 0.34, 0.016, 1))
place("Christmas tree core", cones("Christmas tree core", TIERS, shade_mat))

# String lights spiral around the tree.
bpy.ops.mesh.primitive_uv_sphere_add(radius=0.045, segments=12, ring_count=6)
bulb_mesh = bpy.context.object.data
bpy.data.objects.remove(bpy.context.object, do_unlink=True)
COUNT, TURNS = 150, 7
for k in range(COUNT):
    t = k / COUNT
    z = 0.75 + t * (TOP - 1.0)
    a = t * TURNS * 2 * math.pi
    r = tree_radius(z) + 0.09
    mesh = bulb_mesh.copy()
    mesh.materials.append(bulb_mats[k % len(bulb_mats)])
    obj = bpy.data.objects.new(f"Bulb {k:03d}", mesh)
    obj.location = (r * math.cos(a), r * math.sin(a), z)
    scene.collection.objects.link(obj)

# Ornaments.
for k in range(36):
    z = rng.uniform(0.8, TOP - 0.9)
    a = rng.uniform(0, 2 * math.pi)
    r = tree_radius(z) + 0.1
    add(bpy.ops.mesh.primitive_uv_sphere_add, f"Ornament {k:02d}", rng.choice(ornament_mats),
        smooth=True, radius=(size := rng.uniform(0.08, 0.12)), location=(r * math.cos(a), r * math.sin(a), z - 0.05))
    add(bpy.ops.mesh.primitive_cylinder_add, f"Ornament cap {k:02d}", brass, radius=0.025, depth=0.04,
        vertices=12, location=(r * math.cos(a), r * math.sin(a), z - 0.05 + size))

# Star on top, spinning once per loop.
points = []
for k in range(10):
    ang = math.pi / 2 + k * math.pi / 5
    rad = 0.36 if k % 2 == 0 else 0.15
    points.append((rad * math.cos(ang), rad * math.sin(ang), 0))
star_mesh = bpy.data.meshes.new("Star")  # faceted: rim plus a raised centre on each side
star_mesh.from_pydata([*points, (0, 0, 0.11), (0, 0, -0.11)], [],
                      [(k, (k + 1) % 10, 10) for k in range(10)] + [((k + 1) % 10, k, 11) for k in range(10)])
star_mesh.materials.append(star_mat)
star = bpy.data.objects.new("Star", star_mesh)
star.location = (0, 0, TOP + 0.2)
scene.collection.objects.link(star)
for f, spin in ((1, 0.0), (FRAMES + 1, 2 * math.pi)):
    star.rotation_euler = (math.pi / 2, 0, spin)
    star.keyframe_insert("rotation_euler", frame=f)
linear(star)

# ------------------------------------------------------------------ presents
for k in range(7):
    a = -math.pi / 2 + rng.uniform(-1.2, 1.2)
    dist = rng.uniform(1.4, 2.3)
    w, dpt, h = rng.uniform(0.35, 0.6), rng.uniform(0.35, 0.6), rng.uniform(0.25, 0.5)
    x, y = dist * math.cos(a), dist * math.sin(a)
    rot = rng.uniform(0, math.pi)
    corners = [ground_z(x + dx, y + dy) for dx in (-w / 2, w / 2) for dy in (-dpt / 2, dpt / 2)]
    floor = min(corners) - 0.02
    box = add(bpy.ops.mesh.primitive_cube_add, f"Present {k}", wrap_mats[(0, 3, 1, 2, 0, 3, 1)[k]],
              size=1, location=(x, y, floor + h / 2))
    box.scale = (w, dpt, h)
    box.rotation_euler.z = rot
    bevel = box.modifiers.new("Soft edges", "BEVEL")
    bevel.width, bevel.segments = 0.025, 2
    for i in range(4):  # bow
        ang = rot + math.pi / 4 + i * math.pi / 2
        loop = add(bpy.ops.mesh.primitive_torus_add, f"Bow {k}{i}", ribbon, smooth=True,
                   major_radius=0.075, minor_radius=0.02, major_segments=20, minor_segments=8,
                   location=(x + 0.075 * math.cos(ang), y + 0.075 * math.sin(ang), floor + h + 0.04))
        loop.scale = (1, 0.55, 1.6)
        loop.rotation_euler = (math.radians(65), 0, ang)
    for i, scale in enumerate(((w + 0.01, 0.07, h + 0.01), (0.07, dpt + 0.01, h + 0.01))):
        rb = add(bpy.ops.mesh.primitive_cube_add, f"Ribbon {k}{i}", ribbon,
                 size=1, location=(x, y, floor + h / 2))
        rb.scale = scale
        rb.rotation_euler.z = rot

# ------------------------------------------------------------------ background
PINE = [(0.25, 1.0, 1.3), (0.85, 0.82, 1.2), (1.45, 0.62, 1.1), (2.0, 0.42, 0.95)]
pine_meshes = [(fir(f"Pine {v}", PINE, pine_mat, 1100, 16, 0.32, 0.035, 20 + v),
                cones(f"Pine core {v}", PINE, shade_mat)) for v in range(3)]
placed = 0
while placed < 40:
    x, y = rng.uniform(-24, 24), rng.uniform(8, 28)
    if abs(x - (-6.5)) < 4 and y < 15:
        continue  # keep the cabin in view
    if abs(x) < 3.5 and y < 16:
        continue  # keep the sky behind the tree clear
    s = rng.uniform(0.9, 2.0)
    spin = rng.uniform(0, 2 * math.pi)
    for mesh in pine_meshes[placed % 3]:
        place(f"Pine {placed:02d}", mesh, (x, y, -0.05), s * 1.1, spin)
    placed += 1

# Cabin with lit windows.
CX, CY = -6.5, 11.0


def box(name, mat, loc, dims, bevel=0.0, rot=(0, 0, 0)):
    obj = add(bpy.ops.mesh.primitive_cube_add, name, mat, size=1, location=loc, rotation=rot)
    obj.scale = dims
    bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
    if bevel:
        b = obj.modifiers.new("Bevel", "BEVEL")
        b.width, b.segments = bevel, 3
    return obj


box("Cabin walls", plank, (CX, CY, 1.1), (3.1, 2.3, 2.2))
for k in range(10):  # stacked logs, crossing at the corners
    z = 0.12 + k * 0.23
    for side in (-1, 1):
        add(bpy.ops.mesh.primitive_cylinder_add, "Log", wood, smooth=True, radius=0.13, depth=3.65,
            vertices=20, location=(CX, CY + side * 1.2, z), rotation=(0, math.pi / 2, 0))
        add(bpy.ops.mesh.primitive_cylinder_add, "Log", wood, smooth=True, radius=0.13, depth=2.85,
            vertices=20, location=(CX + side * 1.6, CY, z + 0.115), rotation=(math.pi / 2, 0, 0))
for side in (-1, 1):  # roof: a plank slab with thick snow on it
    tilt = side * math.radians(-42)
    for name, mat, lift, dims in (("Roof boards", plank, 0.0, (4.1, 2.25, 0.08)),
                                  ("Roof snow", snow_mat, 0.15, (4.2, 2.3, 0.26))):
        slab = box(name, mat, (CX, CY + side * (0.76 + lift * 0.67), 2.72 + lift * 0.74), dims,
                   0.0 if mat is plank else 0.11, (tilt, 0, 0))
for side in (-1, 1):  # gable ends
    gable = bpy.data.meshes.new("Gable")
    gx = CX + side * 1.56
    gable.from_pydata([(gx, CY - 1.3, 2.2), (gx, CY + 1.3, 2.2), (gx, CY, 3.36)], [], [(0, 1, 2)])
    gable.materials.append(plank)
    place("Gable", gable)
for k in range(7):  # chimney, in rough courses of stone
    box("Chimney", stone, (CX + 0.95, CY - 0.35, 2.75 + k * 0.17),
        (0.5 + 0.05 * (k % 2), 0.5 + 0.05 * ((k + 1) % 2), 0.16), 0.03)
box("Chimney snow", snow_mat, (CX + 0.95, CY - 0.35, 3.96), (0.62, 0.62, 0.14), 0.06)
FRONT = CY - 1.36
for k, wx in enumerate((CX - 0.98, CX + 0.98)):
    win = add(bpy.ops.mesh.primitive_plane_add, f"Window {k}", window, size=1, location=(wx, FRONT, 1.25))
    win.rotation_euler.x = math.pi / 2
    win.scale = (0.62, 0.66, 1)
    for dx in (-0.33, 0.0, 0.33):
        box("Window frame", plank, (wx + dx, FRONT - 0.02, 1.25), (0.035 if dx == 0 else 0.07, 0.06, 0.74))
    for dz in (-0.35, 0.0, 0.35):
        box("Window frame", plank, (wx, FRONT - 0.02, 1.25 + dz), (0.72, 0.06, 0.035 if dz == 0 else 0.07))
    box("Sill snow", snow_mat, (wx, FRONT - 0.07, 0.92), (0.8, 0.16, 0.08), 0.035)
for k in range(4):
    box("Door plank", plank, (CX - 0.24 + k * 0.16, FRONT, 0.75), (0.15, 0.06, 1.35), 0.012)
add(bpy.ops.mesh.primitive_uv_sphere_add, "Door knob", brass, smooth=True, radius=0.035,
    location=(CX + 0.2, FRONT - 0.06, 0.72))
wreath = place("Door wreath", fir("Door wreath", [(0, 0.17, 0.03)], needles, 60, 12, 0.1, 0.012, 5),
               (CX, FRONT - 0.05, 1.12))
wreath.rotation_euler.x = math.pi / 2
door_light = bpy.data.lights.new("Cabin glow", "POINT")
door_light.color = (1.0, 0.55, 0.2)
door_light.energy = 120
door_light.shadow_soft_size = 0.6
obj = bpy.data.objects.new("Cabin glow", door_light)
obj.location = (-6.5, 9.2, 1.4)
scene.collection.objects.link(obj)

# ------------------------------------------------------------------ snowfall
# Geometry nodes: points falling with scene time, wrapped so the loop is clean.
FALL_H = 7.0
snow = bpy.data.node_groups.new("Snowfall", "GeometryNodeTree")
snow.interface.new_socket("Geometry", in_out="INPUT", socket_type="NodeSocketGeometry")
snow.interface.new_socket("Geometry", in_out="OUTPUT", socket_type="NodeSocketGeometry")
N = snow.nodes
L = snow.links


def sock(sockets, name, kind=None):
    for s in sockets:
        if s.name == name and (kind is None or s.type == kind) and s.enabled:
            return s
    raise KeyError(name)


def math_node(op, a=None, b=None):
    m = N.new("ShaderNodeMath")
    m.operation = op
    for i, v in ((0, a), (1, b)):
        if isinstance(v, (int, float)):
            m.inputs[i].default_value = v
        elif v is not None:
            L.new(v, m.inputs[i])
    return m.outputs[0]


rand = N.new("FunctionNodeRandomValue")
rand.data_type = "FLOAT_VECTOR"
sock(rand.inputs, "Min", "VECTOR").default_value = (-14, -10, 0)
sock(rand.inputs, "Max", "VECTOR").default_value = (14, 14, FALL_H)
sock(rand.inputs, "Seed").default_value = 3
pts = N.new("GeometryNodePoints")
pts.inputs["Count"].default_value = 5000
L.new(sock(rand.outputs, "Value", "VECTOR"), pts.inputs["Position"])

time = N.new("GeometryNodeInputSceneTime")
pos = N.new("GeometryNodeInputPosition")
sep = N.new("ShaderNodeSeparateXYZ")
L.new(pos.outputs[0], sep.inputs[0])
fall = math_node("MULTIPLY", time.outputs["Frame"], FALL_H / FRAMES)
z = math_node("FLOORED_MODULO", math_node("SUBTRACT", sep.outputs["Z"], fall), FALL_H)
sway = math_node("MULTIPLY", math_node("SINE", math_node("ADD", math_node(
    "MULTIPLY", time.outputs["Frame"], 2 * math.pi / FRAMES), sep.outputs["Y"])), 0.25)
comb = N.new("ShaderNodeCombineXYZ")
L.new(math_node("ADD", sep.outputs["X"], sway), comb.inputs["X"])
L.new(sep.outputs["Y"], comb.inputs["Y"])
L.new(z, comb.inputs["Z"])
setpos = N.new("GeometryNodeSetPosition")
L.new(pts.outputs[0], setpos.inputs["Geometry"])
L.new(comb.outputs[0], setpos.inputs["Position"])

flake = N.new("GeometryNodeMeshIcoSphere")
flake.inputs["Radius"].default_value = 0.014
flake.inputs["Subdivisions"].default_value = 2
flake_mat = N.new("GeometryNodeSetMaterial")
flake_mat.inputs["Material"].default_value = principled("Snowflake", (1, 1, 1), rough=0.6)
L.new(flake.outputs["Mesh"], flake_mat.inputs["Geometry"])
size = N.new("FunctionNodeRandomValue")
size.data_type = "FLOAT"
sock(size.inputs, "Min", "VALUE").default_value = 0.6
sock(size.inputs, "Max", "VALUE").default_value = 1.6
inst = N.new("GeometryNodeInstanceOnPoints")
L.new(setpos.outputs[0], inst.inputs["Points"])
L.new(flake_mat.outputs[0], inst.inputs["Instance"])
L.new(sock(size.outputs, "Value", "VALUE"), inst.inputs["Scale"])
out_node = N.new("NodeGroupOutput")
L.new(inst.outputs[0], out_node.inputs[0])
N.new("NodeGroupInput")

holder = bpy.data.objects.new("Snowfall", bpy.data.meshes.new("Snowfall"))
scene.collection.objects.link(holder)
holder.modifiers.new("Snowfall", "NODES").node_group = snow

# ------------------------------------------------------------------ mountains
mountain_mat = principled("Mountain snow and rock", (0.8, 0.86, 1.0), rough=0.7)
mt = Tex(mountain_mat)
mgeo = mt.n.new("ShaderNodeNewGeometry")
for node in mt.n:
    if node.type == "MAPPING":  # world position: the grid is stretched by its scale
        mt.l.new(mgeo.outputs["Position"], node.inputs["Vector"])
crag = mt.noise(0.22, 9)
msep = mt.n.new("ShaderNodeSeparateXYZ")
mt.l.new(mgeo.outputs["Normal"], msep.inputs[0])
cover = mt.math("ADD", msep.outputs["Z"], mt.math("MULTIPLY", mt.math("SUBTRACT", crag, 0.5), 1.5))
mt.color(mt.ramp(cover, (0.5, (0.05, 0.06, 0.09)), (0.62, (0.8, 0.87, 1.0))))  # rock where steep
mt.bump(crag, 1.0, 2.5)
hazy(mountain_mat, start=40, full=170, most=0.45)
bpy.ops.mesh.primitive_grid_add(x_subdivisions=360, y_subdivisions=70, size=1, location=(0, 112, -1.0))
ridge = bpy.context.object
ridge.name = "Mountains"
ridge.scale = (360, 70, 1)
ridge.data.materials.append(mountain_mat)
for name, kind, scale, strength, mid in (("Broad", "CLOUDS", 22, 26, 0.25), ("Peaks", "VORONOI", 9, 11, 0.2)):
    t = bpy.data.textures.new(f"Mountain {name}", kind)
    t.noise_scale = scale
    m = ridge.modifiers.new(name, "DISPLACE")
    m.texture = t
    m.texture_coords = "GLOBAL"
    m.direction = "Z"  # not along normals: the grid is stretched by its scale
    m.strength = strength
    m.mid_level = mid
bpy.ops.object.shade_smooth()

# ------------------------------------------------------------------ moon
cam_pos = Vector((0, -11.5, 1.6))
MOON = cam_pos + Vector((-12, 66.5, 16.4)).normalized() * 160
moon_mat = bpy.data.materials.new("Moon surface")
moon_mat.use_nodes = True
mn, ml = moon_mat.node_tree.nodes, moon_mat.node_tree.links
mn.clear()
mt = Tex(moon_mat)
# Seas (dark patches), then craters at three sizes: a bowl with a raised rim.
seas = mt.ramp(mt.math("ADD", mt.noise(0.13, 6), mt.math("MULTIPLY", mt.noise(0.9, 6), 0.18)),
               (0.5, (0.3, 0.31, 0.36)), (0.68, (1.0, 0.95, 0.84)))
relief = mt.math("MULTIPLY", mt.noise(1.4, 8), 0.35)
for scale, keep, depth in ((0.2, 0.45, 1.0), (0.45, 0.45, 0.5), (1.1, 0.35, 0.22)):
    v = mt.voronoi(scale)
    chosen = mt.math("GREATER_THAN", mt.ramp(v.outputs["Color"], (0, 0.0), (1, 1.0)), keep)
    bowl = mt.ramp(v.outputs["Distance"], (0.0, 0.15), (0.2, 0.25), (0.3, 1.0), (0.42, 0.5))
    relief = mt.math("ADD", relief, mt.math("MULTIPLY", mt.math("MULTIPLY", mt.math("SUBTRACT", bowl, 0.5), chosen), depth))
# The moon glows by itself, so light the relief from the upper left by hand.
lit_by = mn.new("ShaderNodeVectorMath")
lit_by.operation = "DOT_PRODUCT"
lit_by.inputs[1].default_value = Vector((-0.55, -0.7, 0.45)).normalized()
ml.new(mt.bump(relief, 1.0, 1.1), lit_by.inputs[0])
shade = mn.new("ShaderNodeMapRange")
shade.inputs["From Min"].default_value = 0.0
shade.inputs["From Max"].default_value = 1.0
shade.inputs["To Min"].default_value = 0.35
shade.inputs["To Max"].default_value = 2.1
ml.new(lit_by.outputs["Value"], shade.inputs["Value"])
mem = mn.new("ShaderNodeEmission")
ml.new(shade.outputs[0], mem.inputs["Strength"])
ml.new(seas, mem.inputs["Color"])
mout = mn.new("ShaderNodeOutputMaterial")
ml.new(mem.outputs[0], mout.inputs["Surface"])
add(bpy.ops.mesh.primitive_uv_sphere_add, "Moon", moon_mat, smooth=True,
    radius=9.0, location=MOON, segments=96, ring_count=48)

# ------------------------------------------------------------------ Santa
# Santa's sleigh and four reindeer, flying right to left in front of the
# moon. Built facing -X (the direction of travel) around an empty.
red = grainy("Santa red", (0.32, 0.008, 0.01), (0.62, 0.025, 0.025), 14, 0.7)
paint = grainy("Sleigh paint", (0.3, 0.006, 0.008), (0.5, 0.015, 0.015), 3, 0.5, bump=0.1)
fur = grainy("Fur", (0.55, 0.55, 0.55), (0.95, 0.95, 0.93), 20, 0.95, bump=1.0, distance=0.05)
skin = grainy("Skin", (0.65, 0.33, 0.24), (0.8, 0.5, 0.38), 6, 0.6, bump=0.05)
gold = principled("Sleigh gold", (0.9, 0.62, 0.18), rough=0.25, metal=1.0)
deer = grainy("Reindeer", (0.12, 0.05, 0.02), (0.36, 0.2, 0.1), 11, 0.85, bump=0.6, stretch=(0.4, 1, 1))
antler = grainy("Antler", (0.3, 0.2, 0.11), (0.62, 0.48, 0.32), 14, 0.7)
sack = grainy("Sack", (0.16, 0.09, 0.04), (0.42, 0.28, 0.14), 12, 0.95, bump=0.8)
leather = principled("Black leather", (0.012, 0.012, 0.014), rough=0.4)
nose = emission("Rudolph nose", (1.0, 0.05, 0.03), 40.0)
team = bpy.data.objects.new("Santa's sleigh", None)
scene.collection.objects.link(team)


def part(op, name, mat, parent, loc, scale=(1, 1, 1), rot=(0, 0, 0), **kw):
    op(**kw)
    obj = bpy.context.object
    obj.name = name
    obj.data.materials.append(mat)
    obj.parent = parent
    obj.location = loc
    obj.scale = scale
    obj.rotation_euler = rot
    if op is not cube:
        bpy.ops.object.shade_smooth()
    return obj


def limb(name, mat, parent, a, b, r1, r2=None):
    """A tapered rod from a to b."""
    a, b = Vector(a), Vector(b)
    obj = part(cone, name, mat, parent, (a + b) / 2, radius1=r1, radius2=r2 or r1 * 0.75,
               depth=(b - a).length, vertices=12)
    obj.rotation_euler = (b - a).to_track_quat("Z", "Y").to_euler()
    return obj


cube, sphere, cyl, cone = (bpy.ops.mesh.primitive_cube_add, bpy.ops.mesh.primitive_uv_sphere_add,
                           bpy.ops.mesh.primitive_cylinder_add, bpy.ops.mesh.primitive_cone_add)
SPH = dict(segments=28, ring_count=14)
# Sleigh side profile (x, z), swept across its width.
PROFILE = [(-0.95, 0.72), (-0.86, 0.42), (-0.6, 0.18), (0.75, 0.16), (1.0, 0.45), (1.12, 1.12),
           (0.9, 1.08), (0.72, 0.66), (-0.45, 0.6), (-0.7, 0.8), (-0.88, 0.86)]
n_ = len(PROFILE)
hull = bpy.data.meshes.new("Sleigh body")
hull.from_pydata([(x, y, z) for y in (-0.4, 0.4) for x, z in PROFILE], [],
                 [tuple(range(n_)), tuple(range(2 * n_ - 1, n_ - 1, -1))]
                 + [(k, k + n_, (k + 1) % n_ + n_, (k + 1) % n_) for k in range(n_)])
hull.materials.append(paint)
obj = place("Sleigh body", hull)
obj.parent = team
for y in (-0.41, 0.41):  # gold piping round the edge
    for k in range(n_):
        (x1, z1), (x2, z2) = PROFILE[k], PROFILE[(k + 1) % n_]
        limb("Sleigh piping", gold, team, (x1, y, z1), (x2, y, z2), 0.028, 0.028)
for y in (-0.33, 0.33):
    path = [(1.1, -0.1), (-0.9, -0.1), (-1.15, 0.0), (-1.27, 0.2), (-1.2, 0.38), (-1.05, 0.36)]
    for (x1, z1), (x2, z2) in zip(path, path[1:]):
        limb("Runner", gold, team, (x1, y, z1), (x2, y, z2), 0.032, 0.032)
    for x in (-0.55, 0.65):
        limb("Runner strut", gold, team, (x, y, -0.1), (x, y, 0.2), 0.022, 0.022)
part(sphere, "Sack", sack, team, (0.62, 0, 1.15), (0.32, 0.32, 0.38), radius=1, **SPH)
part(sphere, "Santa body", red, team, (0.2, 0, 0.95), (0.36, 0.36, 0.42), radius=1, **SPH)
part(cyl, "Santa belt", leather, team, (0.2, 0, 0.86), radius=0.365, depth=0.09, vertices=28)
part(cyl, "Coat trim", fur, team, (0.2, 0, 0.7), radius=0.34, depth=0.09, vertices=28)
for y in (-1, 1):
    limb("Santa arm", red, team, (0.18, y * 0.3, 1.15), (-0.22, y * 0.27, 0.95), 0.12, 0.1)
    part(sphere, "Santa cuff", fur, team, (-0.22, y * 0.27, 0.95), radius=0.11, **SPH)
    part(sphere, "Santa mitten", leather, team, (-0.33, y * 0.26, 0.93), radius=0.085, **SPH)
for k, (gx, gy, gz) in enumerate(((0.55, -0.16, 1.5), (0.75, 0.1, 1.48), (0.6, 0.17, 1.56))):
    part(cube, "Gift in sack", wrap_mats[k], team, (gx, gy, gz), (0.2, 0.2, 0.2), (0.3 * k, 0.4, 0.5), size=1)
part(sphere, "Santa head", skin, team, (0.12, 0, 1.42), radius=0.17, **SPH)
part(sphere, "Santa beard", fur, team, (0.02, 0, 1.33), (0.12, 0.16, 0.17), radius=1, **SPH)
part(cone, "Santa hat", red, team, (0.18, 0, 1.68), (1, 1, 1), (0, math.radians(25), 0),
     radius1=0.17, radius2=0.02, depth=0.42, vertices=16)
part(sphere, "Hat pompom", fur, team, (0.29, 0, 1.87), radius=0.06, **SPH)
part(cyl, "Hat brim", fur, team, (0.13, 0, 1.53), radius=0.19, depth=0.06, vertices=16)

for k, (x, y) in enumerate(((-2.3, -0.38), (-2.3, 0.38), (-3.9, -0.38), (-3.9, 0.38))):
    body = bpy.data.objects.new(f"Reindeer {k}", None)
    body.parent = team
    body.location = (x, y, 0.55)
    scene.collection.objects.link(body)
    part(sphere, "Body", deer, body, (0, 0, 0), (0.5, 0.18, 0.2), radius=1, **SPH)
    part(sphere, "Chest", deer, body, (-0.3, 0, 0.04), (0.22, 0.17, 0.22), radius=1, **SPH)
    part(sphere, "Tail", fur, body, (0.5, 0, 0.1), (0.1, 0.05, 0.06), radius=1, **SPH)
    limb("Neck", deer, body, (-0.36, 0, 0.08), (-0.62, 0, 0.46), 0.13, 0.08)
    part(sphere, "Head", deer, body, (-0.68, 0, 0.5), (0.13, 0.085, 0.09), radius=1, **SPH)
    limb("Muzzle", deer, body, (-0.7, 0, 0.49), (-0.88, 0, 0.42), 0.07, 0.045)
    part(cyl, "Collar", red, body, (-0.47, 0, 0.24), (1, 1, 1), (0, math.radians(-34), 0),
         radius=0.125, depth=0.05, vertices=20)
    for side in (-1, 1):
        part(sphere, "Ear", deer, body, (-0.6, side * 0.11, 0.56), (0.03, 0.08, 0.035), radius=1, **SPH)
        beam = [(-0.62, side * 0.05, 0.57), (-0.5, side * 0.16, 0.76), (-0.52, side * 0.24, 0.98)]
        limb("Antler", antler, body, beam[0], beam[1], 0.022, 0.018)
        limb("Antler", antler, body, beam[1], beam[2], 0.018, 0.008)
        limb("Antler", antler, body, beam[1], (-0.68, side * 0.2, 0.9), 0.015, 0.006)
        limb("Antler", antler, body, beam[0], (-0.74, side * 0.1, 0.74), 0.014, 0.006)
        # galloping: front legs reach forward and fold, back legs push off
        for hip, knee, hoof in (((-0.33, -0.05), (-0.56, -0.24), (-0.44, -0.44)),
                                ((0.36, -0.04), (0.5, -0.26), (0.74, -0.38))):
            shift = 0.05 * side
            a, b, c = ((px + shift * i, side * 0.1, pz) for i, (px, pz) in enumerate((hip, knee, hoof)))
            limb("Leg", deer, body, a, b, 0.065, 0.035)
            limb("Leg", deer, body, b, c, 0.035, 0.024)
            part(sphere, "Hoof", leather, body, c, radius=0.035, **SPH)
    if k == 2:
        part(sphere, "Nose", nose, body, (-0.9, 0, 0.43), radius=0.05, **SPH)
    # gallop: each reindeer bobs on its own phase
    for f in range(1, FRAMES + 1):
        body.location.z = 0.55 + 0.1 * math.sin(f * 0.5 + k * 1.3)
        body.keyframe_insert("location", index=2, frame=f)

for y in (-0.38, 0.38):  # reins
    rein = bpy.data.curves.new("Rein", "CURVE")
    rein.dimensions = "3D"
    rein.bevel_depth = 0.012
    sp = rein.splines.new("POLY")
    sp.points.add(1)
    sp.points[0].co = (-0.6, y * 0.6, 0.6, 1)
    sp.points[1].co = (-3.9, y, 0.6, 1)
    obj = bpy.data.objects.new("Rein", rein)
    obj.data.materials.append(gold)
    obj.parent = team
    scene.collection.objects.link(obj)

# A soft light that travels with the sleigh, so Santa isn't only a silhouette.
fill = bpy.data.lights.new("Sleigh light", "POINT")
fill.color = (1.0, 0.85, 0.7)
fill.energy = 1100
fill.shadow_soft_size = 1.0
fill.specular_factor = 0.0  # no glare off the paint as the camera angle changes
obj = bpy.data.objects.new("Sleigh light", fill)
obj.parent = team
obj.location = (-1.8, -3.4, 1.6)
scene.collection.objects.link(obj)

# Flight path: crosses in front of the moon around frame 72.
team.scale = (2.2, 2.2, 2.2)
crossing = cam_pos + (MOON - cam_pos) * ((48 - cam_pos.y) / (MOON - cam_pos).y)
for f in range(1, FRAMES + 1):
    x = crossing.x + 0.55 * (72 - f)
    z = crossing.z + 0.02 * (f - 72) + 0.25 * math.sin(f * 0.15)
    team.location = (x, 48, z)
    team.rotation_euler = (0, math.radians(-6) + 0.05 * math.cos(f * 0.15), 0)
    team.keyframe_insert("location", frame=f)
    team.keyframe_insert("rotation_euler", frame=f)

# ------------------------------------------------------------------ lights
moon = bpy.data.lights.new("Moon", "SUN")
moon.color = (0.55, 0.68, 1.0)
moon.energy = 0.9
moon.angle = math.radians(2)
obj = bpy.data.objects.new("Moon", moon)
obj.rotation_euler = (math.radians(58), 0, math.radians(-35))
scene.collection.objects.link(obj)

for name, loc, color, energy, size_ in (
    ("Tree glow front", (0.5, -3.6, 2.6), (1.0, 0.68, 0.4), 170, 1.2),
    ("Tree glow side", (-2.0, -0.4, 2.4), (1.0, 0.5, 0.35), 80, 1.0),
    ("Star glow", (0, -0.3, TOP + 0.2), (1.0, 0.75, 0.3), 25, 0.2),
):
    light = bpy.data.lights.new(name, "POINT")
    light.color = color
    light.energy = energy
    light.shadow_soft_size = size_
    obj = bpy.data.objects.new(name, light)
    obj.location = loc
    scene.collection.objects.link(obj)

# ------------------------------------------------------------------ camera
target = bpy.data.objects.new("Camera Target", None)
target.location = (0, 0, 2.7)
scene.collection.objects.link(target)
pivot = bpy.data.objects.new("Camera Pivot", None)
scene.collection.objects.link(pivot)

cam_data = bpy.data.cameras.new("Camera")
cam_data.lens = 35
cam_data.dof.use_dof = True
cam_data.dof.focus_object = target
cam_data.dof.aperture_fstop = 2.8
cam = bpy.data.objects.new("Camera", cam_data)
cam.location = (0, -11.5, 1.6)
cam.parent = pivot
scene.collection.objects.link(cam)
track = cam.constraints.new("TRACK_TO")
track.target = target
track.track_axis = "TRACK_NEGATIVE_Z"
track.up_axis = "UP_Y"
scene.camera = cam

for f, angle in ((1, math.radians(-14)), (FRAMES, math.radians(14))):
    pivot.rotation_euler = (0, 0, angle)
    pivot.keyframe_insert("rotation_euler", index=2, frame=f)
linear(pivot)

# ------------------------------------------------------------------ bloom
comp = bpy.data.node_groups.new("Bloom", "CompositorNodeTree")
comp.interface.new_socket("Image", in_out="OUTPUT", socket_type="NodeSocketColor")
layers = comp.nodes.new("CompositorNodeRLayers")
glare = comp.nodes.new("CompositorNodeGlare")
glare.inputs["Type"].default_value = "Bloom"
glare.inputs["Quality"].default_value = "High"
glare.inputs["Threshold"].default_value = 1.0
glare.inputs["Strength"].default_value = 0.5
glare.inputs["Size"].default_value = 0.65
group_out = comp.nodes.new("NodeGroupOutput")
comp.links.new(layers.outputs["Image"], glare.inputs["Image"])
comp.links.new(glare.outputs["Image"], group_out.inputs[0])
scene.compositing_node_group = comp
scene.render.use_compositing = True

bpy.ops.wm.save_as_mainfile(filepath=out)
print(f"saved {out}")
