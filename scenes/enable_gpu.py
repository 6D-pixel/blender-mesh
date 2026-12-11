"""Enable Cycles GPU rendering for this run: blender -b scene.blend --python enable_gpu.py -- <METAL|CUDA|OPTIX> ..."""

import sys

import bpy

argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
backend = argv[0] if argv else "CUDA"
prefs = bpy.context.preferences.addons["cycles"].preferences
prefs.compute_device_type = backend
prefs.refresh_devices()
for device in prefs.devices:
    device.use = device.type == backend
used = [d.name for d in prefs.devices if d.use]
bpy.context.scene.cycles.device = "GPU" if used else "CPU"
print("RENDER_DEVICES", used or ["CPU fallback"])
