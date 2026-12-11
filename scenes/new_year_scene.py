"""Build the New Year test scene for blender-mesh and save it as a .blend.

Run headless:

    blender -b --factory-startup --python scenes/new_year_scene.py -- scenes/new_year.blend

A snowy night: a lit Christmas tree with a star, presents, "2027" in gold,
falling snow and a slow camera arc. Everything is procedural (no external
files), so the single .blend is all a worker needs.

All motion is keyframed with linear interpolation, never simulated, so every
machine computes identical positions for every frame regardless of CPU.
Random choices use a fixed seed, so the script always builds the same scene.
"""

import math
import os
import random
import sys

import bmesh
import bpy

FRAME_END = 120
FPS = 24
RESOLUTION = (1280, 720)
SAMPLES = 64
SEED = 2027

rng = random.Random(SEED)


def material(name, color, emission=None, strength=0.0, roughness=0.5, metallic=0.0):
    mat = bpy.data.materials.new(name)
    mat.use_nodes = True
    bsdf = mat.node_tree.nodes["Principled BSDF"]
    bsdf.inputs["Base Color"].default_value = (*color, 1.0)
    bsdf.inputs["Roughness"].default_value = roughness
    bsdf.inputs["Metallic"].default_value = metallic
    if emission is not None:
        bsdf.inputs["Emission Color"].default_value = (*emission, 1.0)
        bsdf.inputs["Emission Strength"].default_value = strength
    return mat


def assign(obj, mat):
    obj.data.materials.clear()
    obj.data.materials.append(mat)


def linear_keys(obj):
    """Make every keyframe on obj linear, so motion is a plain formula."""
    action = obj.animation_data.action if obj.animation_data else None
    if action is None:
        return
    curves = []
    if hasattr(action, "fcurves"):
        curves = list(action.fcurves)
    else:  # layered actions (Blender 4.4+)
        for layer in action.layers:
            for strip in layer.strips:
                for bag in strip.channelbags:
                    curves.extend(bag.fcurves)
    for curve in curves:
        for key in curve.keyframe_points:
            key.interpolation = "LINEAR"


def build():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.name = "NewYear"

    # World: dark winter night.
    world = bpy.data.worlds.new("Night")
    world.use_nodes = True
    background = world.node_tree.nodes["Background"]
    background.inputs["Color"].default_value = (0.01, 0.015, 0.04, 1.0)
    background.inputs["Strength"].default_value = 1.0
    scene.world = world

    # Snowy ground.
    bpy.ops.mesh.primitive_plane_add(size=60, location=(0, 0, 0))
    ground = bpy.context.object
    ground.name = "Ground"
    assign(ground, material("Snow", (0.85, 0.88, 0.95), roughness=0.9))

    # Tree: trunk plus four stacked cones.
    bpy.ops.mesh.primitive_cylinder_add(radius=0.18, depth=0.8, location=(0, 0, 0.4))
    trunk = bpy.context.object
    trunk.name = "Trunk"
    assign(trunk, material("Bark", (0.12, 0.06, 0.03), roughness=0.8))

    needles = material("Needles", (0.02, 0.18, 0.06), roughness=0.7)
    tiers = [(1.6, 1.4, 1.2), (1.25, 1.2, 2.1), (0.9, 1.0, 2.9), (0.55, 0.9, 3.6)]
    for index, (radius, depth, z) in enumerate(tiers):
        bpy.ops.mesh.primitive_cone_add(vertices=48, radius1=radius, depth=depth, location=(0, 0, z))
        cone = bpy.context.object
        cone.name = f"Tier{index}"
        bpy.ops.object.shade_smooth()
        assign(cone, needles)

    # Ornaments: glowing baubles on the cone surfaces.
    palette = [
        ("Red", (0.9, 0.05, 0.05)),
        ("Gold", (1.0, 0.65, 0.1)),
        ("Blue", (0.1, 0.3, 1.0)),
        ("White", (1.0, 0.95, 0.85)),
    ]
    bauble_mats = [material(f"Bauble{n}", c, emission=c, strength=4.0, roughness=0.2) for n, c in palette]
    bpy.ops.mesh.primitive_uv_sphere_add(segments=16, ring_count=8, radius=0.07)
    bauble_template = bpy.context.object
    bauble_mesh = bauble_template.data
    bpy.data.objects.remove(bauble_template)
    for i in range(70):
        radius, depth, z = rng.choice(tiers)
        t = rng.uniform(0.1, 0.85)  # 0 = bottom edge of the tier, 1 = its tip
        height = z - depth / 2 + t * depth
        surface = radius * (1 - t) + 0.05
        angle = rng.uniform(0, 2 * math.pi)
        bauble = bpy.data.objects.new(f"Bauble{i}", bauble_mesh.copy())
        bauble.location = (surface * math.cos(angle), surface * math.sin(angle), height)
        assign(bauble, rng.choice(bauble_mats))
        scene.collection.objects.link(bauble)

    # Star on top: a flat five-pointed star, thickened.
    mesh = bpy.data.meshes.new("Star")
    bm = bmesh.new()
    verts = []
    for k in range(10):
        r = 0.32 if k % 2 == 0 else 0.13
        a = math.pi / 2 + k * math.pi / 5
        verts.append(bm.verts.new((r * math.cos(a), 0.0, r * math.sin(a))))
    bm.faces.new(verts)
    bm.to_mesh(mesh)
    bm.free()
    star = bpy.data.objects.new("Star", mesh)
    star.location = (0, 0, 4.35)
    solidify = star.modifiers.new("Thickness", "SOLIDIFY")
    solidify.thickness = 0.06
    gold = (1.0, 0.75, 0.2)
    assign(star, material("StarGold", gold, emission=gold, strength=12.0, metallic=1.0, roughness=0.2))
    scene.collection.objects.link(star)

    # Presents under the tree.
    for i, (x, y, s, color) in enumerate(
        [(1.3, -0.9, 0.45, (0.7, 0.05, 0.08)), (-1.2, -1.0, 0.38, (0.05, 0.25, 0.7)), (0.2, -1.5, 0.3, (0.8, 0.7, 0.1))]
    ):
        bpy.ops.mesh.primitive_cube_add(size=s, location=(x, y, s / 2))
        present = bpy.context.object
        present.name = f"Present{i}"
        present.rotation_euler.z = rng.uniform(-0.6, 0.6)
        assign(present, material(f"Wrap{i}", color, roughness=0.4))

    # "2027" in glowing gold behind the tree.
    curve = bpy.data.curves.new("Year", type="FONT")
    curve.body = "2027"
    curve.align_x = "CENTER"
    curve.size = 1.3
    curve.extrude = 0.08
    curve.bevel_depth = 0.015
    year = bpy.data.objects.new("Year", curve)
    year.location = (0, 5.0, 5.3)
    year.rotation_euler = (math.radians(90), 0, 0)
    curve.materials.append(material("YearGold", gold, emission=gold, strength=6.0, metallic=1.0, roughness=0.25))
    scene.collection.objects.link(year)

    # Falling snow: linked copies of one small icosphere, keyframed straight down.
    bpy.ops.mesh.primitive_ico_sphere_add(subdivisions=1, radius=0.025)
    flake_template = bpy.context.object
    flake_mesh = flake_template.data
    bpy.data.objects.remove(flake_template)
    flake_mesh.materials.append(material("Flake", (1, 1, 1), emission=(1, 1, 1), strength=0.6, roughness=0.6))
    for i in range(300):
        flake = bpy.data.objects.new(f"Flake{i}", flake_mesh)
        x, y = rng.uniform(-7, 7), rng.uniform(-7, 4)
        z0 = rng.uniform(0.5, 9.0)
        fall = rng.uniform(3.0, 5.5)
        drift = rng.uniform(-0.4, 0.4)
        scene.collection.objects.link(flake)
        flake.location = (x, y, z0)
        flake.keyframe_insert("location", frame=1)
        flake.location = (x + drift, y, z0 - fall)
        flake.keyframe_insert("location", frame=FRAME_END)
        linear_keys(flake)

    # Lights: cool moonlight plus a warm glow at the tree.
    moon = bpy.data.lights.new("Moon", type="SUN")
    moon.energy = 0.6
    moon.color = (0.6, 0.7, 1.0)
    moon_obj = bpy.data.objects.new("Moon", moon)
    moon_obj.rotation_euler = (math.radians(50), 0, math.radians(30))
    scene.collection.objects.link(moon_obj)

    glow = bpy.data.lights.new("TreeGlow", type="POINT")
    glow.energy = 250
    glow.color = (1.0, 0.7, 0.4)
    glow_obj = bpy.data.objects.new("TreeGlow", glow)
    glow_obj.location = (0.8, -2.2, 1.8)
    scene.collection.objects.link(glow_obj)

    # Camera: slow linear arc around the tree, always aimed at its middle.
    target = bpy.data.objects.new("CameraTarget", None)
    target.location = (0, 0, 2.7)
    scene.collection.objects.link(target)
    pivot = bpy.data.objects.new("CameraPivot", None)
    scene.collection.objects.link(pivot)
    cam_data = bpy.data.cameras.new("Camera")
    cam_data.lens = 30
    camera = bpy.data.objects.new("Camera", cam_data)
    camera.location = (0, -10, 2.6)
    camera.parent = pivot
    track = camera.constraints.new("TRACK_TO")
    track.target = target
    track.track_axis = "TRACK_NEGATIVE_Z"
    track.up_axis = "UP_Y"
    scene.collection.objects.link(camera)
    scene.camera = camera
    pivot.rotation_euler.z = math.radians(-20)
    pivot.keyframe_insert("rotation_euler", index=2, frame=1)
    pivot.rotation_euler.z = math.radians(20)
    pivot.keyframe_insert("rotation_euler", index=2, frame=FRAME_END)
    linear_keys(pivot)

    # Render settings.
    scene.frame_start = 1
    scene.frame_end = FRAME_END
    scene.render.fps = FPS
    scene.render.resolution_x, scene.render.resolution_y = RESOLUTION
    scene.render.resolution_percentage = 100
    scene.render.engine = "CYCLES"
    scene.cycles.samples = SAMPLES
    scene.cycles.use_denoising = True
    scene.cycles.seed = 0
    scene.cycles.use_animated_seed = False
    scene.cycles.device = "GPU"
    scene.render.image_settings.file_format = "PNG"
    scene.render.filepath = "//frames/frame_"


def main():
    argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    out = argv[0] if argv else "new_year.blend"
    build()
    bpy.ops.wm.save_as_mainfile(filepath=os.path.abspath(out), compress=True)
    print("SAVED", out)


main()
