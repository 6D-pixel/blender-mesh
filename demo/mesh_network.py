"""Build the blender-mesh demo scene: a glowing network of nodes with light
pulses travelling along its links, seen by a slowly orbiting camera.

    blender -b --factory-startup --python demo/mesh_network.py -- out.blend

Everything is animated with keyframes (no drivers or scripts), because
blender-mesh workers open scenes with --disable-autoexec.
"""

import math
import random
import sys

import bpy
from mathutils import Vector

FRAMES = 120  # 5 s at 24 fps; the camera orbit and the pulses loop over this
SEED = 7

out = sys.argv[sys.argv.index("--") + 1] if "--" in sys.argv else "mesh_network.blend"
rng = random.Random(SEED)

# ------------------------------------------------------------------ reset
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
scene.cycles.transparent_max_bounces = 2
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
bg.inputs["Color"].default_value = (0.004, 0.006, 0.014, 1)
bg.inputs["Strength"].default_value = 1.0


# ------------------------------------------------------------------ materials
def emission(name, color, strength):
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    nodes = mat.node_tree.nodes
    nodes.clear()
    em = nodes.new("ShaderNodeEmission")
    em.inputs["Color"].default_value = (*color, 1)
    em.inputs["Strength"].default_value = strength
    outp = nodes.new("ShaderNodeOutputMaterial")
    mat.node_tree.links.new(em.outputs[0], outp.inputs["Surface"])
    return mat


PALETTE = [
    ((0.10, 0.65, 1.00), 4.0),   # cyan
    ((1.00, 0.42, 0.08), 5.0),   # orange (Blender)
    ((0.75, 0.25, 1.00), 4.0),   # violet
]
node_mats = [emission(f"Node {i}", c, s) for i, (c, s) in enumerate(PALETTE)]
link_mat = emission("Link", (0.12, 0.45, 0.9), 0.9)
pulse_mat = emission("Pulse", (0.85, 0.95, 1.0), 20.0)

floor_mat = bpy.data.materials.new("Floor")
floor_mat.use_nodes = True
bsdf = floor_mat.node_tree.nodes["Principled BSDF"]
bsdf.inputs["Base Color"].default_value = (0.008, 0.009, 0.012, 1)
bsdf.inputs["Roughness"].default_value = 0.12
bsdf.inputs["Metallic"].default_value = 0.0

# ------------------------------------------------------------------ nodes
CENTER = Vector((0, 0, 2.2))
points = []
while len(points) < 34:
    p = Vector((rng.uniform(-6.5, 6.5), rng.uniform(-6.5, 6.5), rng.uniform(-1.6, 1.6)))
    if (p.x / 6.5) ** 2 + (p.y / 6.5) ** 2 + (p.z / 1.6) ** 2 > 1:
        continue
    p += CENTER
    if all((p - q).length > 1.5 for q in points):
        points.append(p)

hubs = set(rng.sample(range(len(points)), 5))
for i, p in enumerate(points):
    radius = rng.uniform(0.26, 0.34) if i in hubs else rng.uniform(0.09, 0.17)
    bpy.ops.mesh.primitive_uv_sphere_add(radius=radius, location=p, segments=32, ring_count=16)
    obj = bpy.context.object
    obj.name = f"Node {i:02d}"
    bpy.ops.object.shade_smooth()
    mat = node_mats[1] if i in hubs else node_mats[0 if rng.random() < 0.7 else 2]
    obj.data.materials.append(mat)

# ------------------------------------------------------------------ links
edges = set()
for i, p in enumerate(points):
    nearest = sorted(range(len(points)), key=lambda j: (points[j] - p).length)[1:4]
    for j in nearest[: rng.choice([2, 3])]:
        edges.add((min(i, j), max(i, j)))
edges = sorted(edges)

for n, (i, j) in enumerate(edges):
    curve = bpy.data.curves.new(f"Link {n:02d}", "CURVE")
    curve.dimensions = "3D"
    curve.bevel_depth = 0.012
    curve.bevel_resolution = 2
    spline = curve.splines.new("POLY")
    spline.points.add(1)
    spline.points[0].co = (*points[i], 1)
    spline.points[1].co = (*points[j], 1)
    obj = bpy.data.objects.new(curve.name, curve)
    obj.data.materials.append(link_mat)
    scene.collection.objects.link(obj)

# ------------------------------------------------------------------ pulses
# Each pulse runs along one link, looping a whole number of times in FRAMES
# frames so the animation loops cleanly. Keyed on every frame.
bpy.ops.mesh.primitive_uv_sphere_add(radius=0.05, segments=16, ring_count=8)
pulse_mesh = bpy.context.object.data
pulse_mesh.materials.append(pulse_mat)
bpy.data.objects.remove(bpy.context.object, do_unlink=True)

for n, (i, j) in enumerate(rng.sample(edges, min(30, len(edges)))):
    a, b = (points[i], points[j]) if rng.random() < 0.5 else (points[j], points[i])
    period = rng.choice([30, 40, 60])
    phase = rng.randrange(period)
    obj = bpy.data.objects.new(f"Pulse {n:02d}", pulse_mesh)
    scene.collection.objects.link(obj)
    for f in range(1, FRAMES + 1):
        t = ((f - 1 + phase) % period) / period
        obj.location = a.lerp(b, t)
        obj.keyframe_insert("location", frame=f)

# ------------------------------------------------------------------ floor
bpy.ops.mesh.primitive_plane_add(size=80, location=(0, 0, 0))
bpy.context.object.name = "Floor"
bpy.context.object.data.materials.append(floor_mat)

# ------------------------------------------------------------------ camera
target = bpy.data.objects.new("Camera Target", None)
target.location = CENTER
scene.collection.objects.link(target)

pivot = bpy.data.objects.new("Camera Pivot", None)
pivot.location = (0, 0, 0)
scene.collection.objects.link(pivot)

cam_data = bpy.data.cameras.new("Camera")
cam_data.lens = 38
cam_data.dof.use_dof = True
cam_data.dof.focus_object = target
cam_data.dof.aperture_fstop = 3.2
cam = bpy.data.objects.new("Camera", cam_data)
cam.location = (0, -13.5, 5.2)
cam.parent = pivot
scene.collection.objects.link(cam)
track = cam.constraints.new("TRACK_TO")
track.target = target
track.track_axis = "TRACK_NEGATIVE_Z"
track.up_axis = "UP_Y"
scene.camera = cam

for f, angle in ((1, 0.0), (FRAMES + 1, math.radians(48))):
    pivot.rotation_euler = (0, 0, angle)
    pivot.keyframe_insert("rotation_euler", index=2, frame=f)


def make_linear(obj):
    action = obj.animation_data.action
    curves = getattr(action, "fcurves", None)
    if curves is None:  # Blender 5 layered actions
        curves = [fc for layer in action.layers for strip in layer.strips
                  for bag in strip.channelbags for fc in bag.fcurves]
    for fc in curves:
        for kp in fc.keyframe_points:
            kp.interpolation = "LINEAR"


make_linear(pivot)

# ------------------------------------------------------------------ bloom
comp = bpy.data.node_groups.new("Bloom", "CompositorNodeTree")
comp.interface.new_socket("Image", in_out="OUTPUT", socket_type="NodeSocketColor")
layers = comp.nodes.new("CompositorNodeRLayers")
glare = comp.nodes.new("CompositorNodeGlare")
glare.inputs["Type"].default_value = "Bloom"
glare.inputs["Quality"].default_value = "High"
glare.inputs["Threshold"].default_value = 0.8
glare.inputs["Strength"].default_value = 0.55
glare.inputs["Size"].default_value = 0.7
group_out = comp.nodes.new("NodeGroupOutput")
comp.links.new(layers.outputs["Image"], glare.inputs["Image"])
comp.links.new(glare.outputs["Image"], group_out.inputs[0])
scene.compositing_node_group = comp
scene.render.use_compositing = True

bpy.ops.wm.save_as_mainfile(filepath=out)
print(f"saved {out}: {len(points)} nodes, {len(edges)} links")
