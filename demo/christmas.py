"""Build the blender-mesh demo scene: a snowy Christmas night. A decorated
tree with twinkling lights and a spinning star, presents, falling snow, pine
trees and a cabin with warm windows, seen by a slowly orbiting camera.

    blender -b --factory-startup --python demo/christmas.py -- out.blend

Animated only with keyframes and geometry nodes (no drivers or scripts),
because blender-mesh workers open scenes with --disable-autoexec.
"""

import math
import random
import sys

import bpy
from mathutils import Vector

FRAMES = 120  # 5 s at 24 fps; snow, twinkle and star loop over this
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
bg = world.node_tree.nodes["Background"]
bg.inputs["Color"].default_value = (0.012, 0.022, 0.06, 1)
bg.inputs["Strength"].default_value = 1.0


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
              size=1, location=(x, y, h / 2 + 0.08))
    box.scale = (w, dpt, h)
    box.rotation_euler.z = rot
    for i, scale in enumerate(((w + 0.01, 0.07, h + 0.01), (0.07, dpt + 0.01, h + 0.01))):
        rb = add(bpy.ops.mesh.primitive_cube_add, f"Ribbon {k}{i}", ribbon,
                 size=1, location=(x, y, h / 2 + 0.08))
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
