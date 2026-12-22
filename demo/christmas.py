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
snow_mat = principled("Snow", (0.85, 0.9, 1.0), rough=0.45)
needles = principled("Needles", (0.012, 0.085, 0.03), rough=0.7)
pine_mat = principled("Pine", (0.015, 0.06, 0.035), rough=0.8)
bark = principled("Bark", (0.08, 0.04, 0.02), rough=0.9)
wood = principled("Cabin", (0.12, 0.05, 0.025), rough=0.8)
window = emission("Window", (1.0, 0.55, 0.2), 6.0)
star_mat = emission("Star", (1.0, 0.75, 0.25), 18.0)
ornament_mats = [
    principled("Red ornament", (0.6, 0.02, 0.02), rough=0.12, metal=1.0),
    principled("Gold ornament", (0.9, 0.6, 0.15), rough=0.15, metal=1.0),
    principled("Silver ornament", (0.8, 0.82, 0.88), rough=0.1, metal=1.0),
]
wrap_mats = [
    principled("Red paper", (0.45, 0.02, 0.03), rough=0.4),
    principled("Green paper", (0.02, 0.22, 0.08), rough=0.4),
    principled("Blue paper", (0.03, 0.08, 0.35), rough=0.4),
    principled("White paper", (0.8, 0.8, 0.78), rough=0.4),
]
ribbon = principled("Ribbon", (0.95, 0.7, 0.2), rough=0.25, metal=0.6)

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
hazy(wood)

# ------------------------------------------------------------------ ground
ground = add(bpy.ops.mesh.primitive_grid_add, "Snow ground", snow_mat, smooth=True,
             x_subdivisions=220, y_subdivisions=220, size=70)
tex = bpy.data.textures.new("Snow drifts", "CLOUDS")
tex.noise_scale = 2.5
disp = ground.modifiers.new("Drifts", "DISPLACE")
disp.texture = tex
disp.strength = 0.35
disp.mid_level = 0.6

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
for n, (base, radius, height) in enumerate(TIERS):
    tier = add(bpy.ops.mesh.primitive_cone_add, f"Tier {n}", needles, vertices=48,
               radius1=radius, radius2=0, depth=height, location=(0, 0, base + height / 2))
    sub = tier.modifiers.new("Subdivide", "SUBSURF")
    sub.subdivision_type = "SIMPLE"  # keeps the cone's shape, just adds geometry
    sub.levels = sub.render_levels = 3
    t = bpy.data.textures.new(f"Tier noise {n}", "VORONOI")
    t.noise_scale = 0.18
    d = tier.modifiers.new("Needles", "DISPLACE")
    d.texture = t
    d.strength = 0.08
    bpy.ops.object.shade_smooth()

# String lights spiral around the tree.
bpy.ops.mesh.primitive_uv_sphere_add(radius=0.045, segments=12, ring_count=6)
bulb_mesh = bpy.context.object.data
bpy.data.objects.remove(bpy.context.object, do_unlink=True)
COUNT, TURNS = 150, 7
for k in range(COUNT):
    t = k / COUNT
    z = 0.75 + t * (TOP - 1.0)
    a = t * TURNS * 2 * math.pi
    r = tree_radius(z) + 0.03
    mesh = bulb_mesh.copy()
    mesh.materials.append(bulb_mats[k % len(bulb_mats)])
    obj = bpy.data.objects.new(f"Bulb {k:03d}", mesh)
    obj.location = (r * math.cos(a), r * math.sin(a), z)
    scene.collection.objects.link(obj)

# Ornaments.
for k in range(36):
    z = rng.uniform(0.8, TOP - 0.9)
    a = rng.uniform(0, 2 * math.pi)
    r = tree_radius(z) + 0.04
    add(bpy.ops.mesh.primitive_uv_sphere_add, f"Ornament {k:02d}", rng.choice(ornament_mats),
        smooth=True, radius=rng.uniform(0.07, 0.11), location=(r * math.cos(a), r * math.sin(a), z - 0.05))

# Star on top, spinning once per loop.
points = []
for k in range(10):
    ang = math.pi / 2 + k * math.pi / 5
    rad = 0.36 if k % 2 == 0 else 0.15
    points.append((rad * math.cos(ang), rad * math.sin(ang), 0))
curve = bpy.data.curves.new("Star", "CURVE")
curve.dimensions = "2D"
curve.fill_mode = "BOTH"
curve.extrude = 0.04
curve.bevel_depth = 0.01
spline = curve.splines.new("POLY")
spline.points.add(len(points) - 1)
for p, co in zip(spline.points, points):
    p.co = (*co, 1)
spline.use_cyclic_u = True
star = bpy.data.objects.new("Star", curve)
star.data.materials.append(star_mat)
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
    box = add(bpy.ops.mesh.primitive_cube_add, f"Present {k}", rng.choice(wrap_mats),
              size=1, location=(x, y, h / 2 - 0.04))
    box.scale = (w, dpt, h)
    box.rotation_euler.z = rot
    for i, scale in enumerate(((w + 0.01, 0.07, h + 0.01), (0.07, dpt + 0.01, h + 0.01))):
        rb = add(bpy.ops.mesh.primitive_cube_add, f"Ribbon {k}{i}", ribbon,
                 size=1, location=(x, y, h / 2 - 0.04))
        rb.scale = scale
        rb.rotation_euler.z = rot

# ------------------------------------------------------------------ background
bpy.ops.mesh.primitive_cone_add(vertices=10, radius1=1.0, radius2=0, depth=2.6)
pine_mesh = bpy.context.object.data
pine_mesh.materials.append(pine_mat)
bpy.data.objects.remove(bpy.context.object, do_unlink=True)
bpy.ops.mesh.primitive_cone_add(vertices=10, radius1=0.55, radius2=0, depth=1.2)
cap_mesh = bpy.context.object.data
cap_mesh.materials.append(snow_mat)
bpy.data.objects.remove(bpy.context.object, do_unlink=True)
placed = 0
while placed < 40:
    x, y = rng.uniform(-24, 24), rng.uniform(8, 28)
    if abs(x - (-6.5)) < 4 and y < 15:
        continue  # keep the cabin in view
    if abs(x) < 3.5 and y < 16:
        continue  # keep the sky behind the tree clear
    s = rng.uniform(0.9, 2.0)
    for mesh, dz in ((pine_mesh, 1.3), (cap_mesh, 2.2)):
        obj = bpy.data.objects.new(f"Pine {placed:02d}", mesh)
        obj.location = (x, y, dz * s)
        obj.scale = (s, s, s)
        scene.collection.objects.link(obj)
    placed += 1

# Cabin with lit windows.
cabin = add(bpy.ops.mesh.primitive_cube_add, "Cabin", wood, size=1, location=(-6.5, 11, 1.1))
cabin.scale = (3.2, 2.4, 2.2)
roof = add(bpy.ops.mesh.primitive_cube_add, "Roof", snow_mat, size=1, location=(-6.5, 11, 2.2))
roof.scale = (3.5, 1.85, 1.85)
roof.rotation_euler.x = math.pi / 4  # a cube on its edge makes a gable roof
for k, wx in enumerate((-7.3, -5.7)):
    win = add(bpy.ops.mesh.primitive_plane_add, f"Window {k}", window, size=1,
              location=(wx, 11 - 1.21, 1.25))
    win.rotation_euler.x = math.pi / 2
    win.scale = (0.55, 0.6, 1)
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
mountain_mat = hazy(principled("Mountain snow", (0.8, 0.86, 1.0), rough=0.6), start=40, full=170, most=0.45)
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
noise = mn.new("ShaderNodeTexNoise")
noise.inputs["Scale"].default_value = 0.22
noise.inputs["Detail"].default_value = 8
mramp = mn.new("ShaderNodeValToRGB")
mramp.color_ramp.elements[0].position = 0.42
mramp.color_ramp.elements[0].color = (0.3, 0.31, 0.38, 1)
mramp.color_ramp.elements[1].position = 0.62
mramp.color_ramp.elements[1].color = (1.0, 0.97, 0.88, 1)
ml.new(noise.outputs["Fac"], mramp.inputs["Fac"])
mem = mn.new("ShaderNodeEmission")
mem.inputs["Strength"].default_value = 2.2
ml.new(mramp.outputs["Color"], mem.inputs["Color"])
mout = mn.new("ShaderNodeOutputMaterial")
ml.new(mem.outputs[0], mout.inputs["Surface"])
add(bpy.ops.mesh.primitive_uv_sphere_add, "Moon", moon_mat, smooth=True,
    radius=9.0, location=MOON, segments=48, ring_count=24)

# ------------------------------------------------------------------ Santa
# Santa's sleigh and four reindeer, flying right to left in front of the
# moon. Built facing -X (the direction of travel) around an empty.
red = principled("Santa red", (0.55, 0.02, 0.02), rough=0.45)
fur = principled("Fur", (0.9, 0.9, 0.88), rough=0.9)
skin = principled("Skin", (0.8, 0.5, 0.38), rough=0.6)
gold = principled("Sleigh gold", (0.9, 0.62, 0.18), rough=0.25, metal=1.0)
deer = principled("Reindeer", (0.22, 0.11, 0.05), rough=0.8)
antler = principled("Antler", (0.5, 0.38, 0.25), rough=0.7)
sack = principled("Sack", (0.35, 0.22, 0.1), rough=0.9)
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
    return obj


cube, sphere, cyl, cone = (bpy.ops.mesh.primitive_cube_add, bpy.ops.mesh.primitive_uv_sphere_add,
                           bpy.ops.mesh.primitive_cylinder_add, bpy.ops.mesh.primitive_cone_add)
SPH = dict(segments=16, ring_count=8)
part(cube, "Sleigh body", red, team, (0.1, 0, 0.35), (1.5, 0.75, 0.45), size=1)
part(cube, "Sleigh back", red, team, (0.75, 0, 0.7), (0.25, 0.75, 0.6), size=1)
part(cube, "Sleigh trim", gold, team, (0.1, 0, 0.6), (1.52, 0.77, 0.06), size=1)
for y in (-0.33, 0.33):
    part(cube, "Runner", gold, team, (0.0, y, -0.02), (2.0, 0.05, 0.05), size=1)
    part(cyl, "Runner tip", gold, team, (-1.0, y, 0.12), (1, 1, 1), (math.pi / 2, 0, 0),
         radius=0.15, depth=0.05, vertices=16)
part(sphere, "Sack", sack, team, (0.62, 0, 1.15), (0.32, 0.32, 0.38), radius=1, **SPH)
part(sphere, "Santa body", red, team, (0.2, 0, 0.95), (0.36, 0.36, 0.42), radius=1, **SPH)
part(sphere, "Santa belt", fur, team, (0.2, 0, 0.82), (0.37, 0.37, 0.08), radius=1, **SPH)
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
    part(sphere, "Body", deer, body, (0, 0, 0), (0.55, 0.2, 0.22), radius=1, **SPH)
    part(cyl, "Neck", deer, body, (-0.45, 0, 0.25), (1, 1, 1), (0, math.radians(-40), 0),
         radius=0.08, depth=0.4, vertices=10)
    part(sphere, "Head", deer, body, (-0.62, 0, 0.45), (0.17, 0.1, 0.1), radius=1, **SPH)
    for side in (-1, 1):
        part(cyl, "Antler", antler, body, (-0.55, side * 0.07, 0.65), (1, 1, 1),
             (side * math.radians(25), math.radians(-15), 0), radius=0.018, depth=0.3, vertices=6)
    for lx in (-0.35, 0.35):
        for ly in (-0.1, 0.1):
            part(cyl, "Leg", deer, body, (lx, ly, -0.32), (1, 1, 1),
                 (0, math.radians(35 if lx < 0 else -35), 0), radius=0.03, depth=0.45, vertices=6)
    if k == 2:
        part(sphere, "Nose", nose, body, (-0.8, 0, 0.44), radius=0.05, **SPH)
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
    ("Tree glow front", (0.3, -2.2, 1.4), (1.0, 0.6, 0.3), 90, 1.0),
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
