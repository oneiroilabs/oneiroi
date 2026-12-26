extends SceneTree
# Times one scene and prints medians in ms, for the same spheres, camera and
# sun as `light_bench` of oneiroi-bevy. For benchmarks/godot.md.
#   Godot --path check --gpu-profile --disable-vsync --script bench.gd -- <scene> <who> <count> <shadows|sun> <still|moving|nodes> [picture.png] [budget=<ms>]
# scene: sphere, colored (each in a color of its own), fence, palace or meadow. Or
# forest<trees a side>-<view> and city<districts a side>-<view>, looked at from as far as in
# `references_bench` of oneiroi-bevy: overview, across, close or inside. who: ours (an OneiroiInstance each), meshes
# (a MeshInstance3D each, spheres only) or none (what Godot needs without them). moving:
# the camera does a little, so the detail is found anew in every frame. nodes: all of
# them do. budget: what a frame may take, see Design > Godot in the book.

const FRAMES := 300
const WARM_SECONDS := 4.0

func median(values: Array) -> float:
	values.sort()
	return values[(values.size() - 1) / 2] if values.size() else -1.0

func color_of(index: int) -> Color:
	return Color.from_hsv(fmod(index * 0.618, 1.0), 0.6, 0.8)

# Where `overview`, `across`, `close` and `inside` look from, for something as large as `radius`.
func eye_of(view: String, middle: Vector3, radius: float) -> Vector3:
	var at = {"overview": [2.2, 0.45], "across": [1.2, 0.06], "close": [0.5, 0.2], "inside": [40 / radius, 0.3]}[view]
	return middle + radius * at[0] * Vector3(cos(at[1]) * sin(0.6), sin(at[1]), cos(at[1]) * cos(0.6))

func _init():
	var a: PackedStringArray = []
	var budget := 0.0
	for arg in OS.get_cmdline_user_args():
		if arg.begins_with("budget="): budget = float(arg.trim_prefix("budget="))
		else: a.append(arg)
	ProjectSettings.set_setting("oneiroi/drawing/frame_budget_ms", budget)
	var of := a[0].split("-")
	var scene := of[0].rstrip("0123456789")
	var number := float(of[0].trim_prefix(scene))
	var count := int(a[2])
	var side := ceilf(sqrt(count))
	var spacing := {"sphere": 2.5, "colored": 2.5, "fence": 6.0, "palace": 60.0, "meadow": 60.0}.get(a[0], 0.0) as float
	# In a viewport of its own, so the size of the screen doesn't matter.
	var view := SubViewport.new()
	view.size = Vector2i(2560, 1440)
	view.render_target_update_mode = SubViewport.UPDATE_ALWAYS
	view.own_world_3d = true
	root.add_child(view)
	root.disable_3d = true
	var env := Environment.new()
	env.background_mode = Environment.BG_COLOR
	env.background_color = Color(0.35, 0.4, 0.45)
	env.ambient_light_source = Environment.AMBIENT_SOURCE_COLOR
	env.ambient_light_color = Color(0.3, 0.3, 0.35)
	var world := WorldEnvironment.new()
	world.environment = env
	view.add_child(world)
	var sun := DirectionalLight3D.new()
	sun.shadow_enabled = a[3] == "shadows"
	sun.directional_shadow_max_distance = 150.0
	view.add_child(sun)
	sun.look_at_from_position(Vector3(2, 3, 2), Vector3.ZERO)
	var camera := Camera3D.new()
	camera.fov = 45
	camera.far = 1000 if of.size() == 1 else 100000
	view.add_child(camera)
	if of.size() > 1:
		var middle := Vector3(0, 1.37 if scene == "forest" else 7.0, 0)
		var radius := number * (9.8 if scene == "forest" else 136.0)
		camera.look_at_from_position(eye_of(of[1], middle, radius), middle)
	elif a[0] == "palace":
		camera.look_at_from_position(Vector3(6, 5, 16), Vector3(0, 3, 0))
	elif a[0] == "meadow":
		camera.look_at_from_position(Vector3(8, 5, 12), Vector3.ZERO)
	elif count == 1 and a[0] == "sphere":
		camera.look_at_from_position(Vector3(0, 0, 1.2), Vector3.ZERO)
	elif count == 1:
		camera.look_at_from_position(Vector3(2, 1.6, 4), Vector3(0, 0.6, 0))
	else:
		var far := side * spacing / 2.5
		camera.look_at_from_position(Vector3(0, far * 2.0, far * 2.2), Vector3.ZERO)
	var half := (side - 1) / 2
	var places := []
	for i in count:
		places.append(Vector3((i % int(side) - half) * spacing, 0, (i / int(side) - half) * spacing))
	var shown := []
	var moved := []
	if a[1] == "ours":
		var library = ClassDB.class_call_static("OneiroiCheck", "example", "city" if scene == "city" else of[0])
		for at in places:
			var node: Node3D = ClassDB.instantiate("OneiroiInstance")
			node.library = library
			node.position = at
			if a[0] == "colored": node.set("parameters/color", color_of(shown.size()))
			if scene == "city": node.set("parameters/districts", int(number))
			view.add_child(node)
			shown.append(node)
			moved.append(node)
	elif a[1] == "meshes":
		var mesh := SphereMesh.new()
		mesh.radial_segments = 64
		mesh.rings = 32
		mesh.radius = 1.0
		mesh.height = 2.0
		mesh.material = StandardMaterial3D.new()
		for at in places:
			var it := MeshInstance3D.new()
			it.mesh = mesh
			it.position = at
			if a[0] == "colored":
				it.material_override = StandardMaterial3D.new()
				it.material_override.albedo_color = color_of(moved.size())
			view.add_child(it)
			moved.append(it)
	var rid := view.get_viewport_rid()
	RenderingServer.viewport_set_measure_render_time(rid, true)
	var start := Time.get_ticks_msec()
	while Time.get_ticks_msec() - start < WARM_SECONDS * 1000: await process_frame
	var found := {}
	var add = func(what: String, value: float):
		if not found.has(what): found[what] = []
		found[what].append(value)
	var rd := RenderingServer.get_rendering_device()
	var last := Time.get_ticks_usec()
	var from := camera.position
	for frame in FRAMES:
		if a[4] == "moving":
			camera.position = from + Vector3(0.001 * (frame % 2), 0, 0)
		if a[4] == "nodes":
			for node in moved: node.position.y = 0.001 * (frame % 2)
		await process_frame
		var now := Time.get_ticks_usec()
		add.call("frame", (now - last) / 1000.0)
		last = now
		add.call("cpu setup", RenderingServer.get_frame_setup_time_cpu())
		add.call("cpu viewport", RenderingServer.viewport_get_measured_render_time_cpu(rid))
		add.call("gpu viewport", RenderingServer.viewport_get_measured_render_time_gpu(rid))
		var stamps := rd.get_captured_timestamps_count()
		if stamps: add.call("gpu whole", (rd.get_captured_timestamp_gpu_time(stamps - 1) - rd.get_captured_timestamp_gpu_time(0)) / 1e6)
		var sums := {}
		for i in rd.get_captured_timestamps_count() - 1:
			var name := rd.get_captured_timestamp_name(i).strip_edges()
			var took := (rd.get_captured_timestamp_gpu_time(i + 1) - rd.get_captured_timestamp_gpu_time(i)) / 1e6
			sums[name] = sums.get(name, 0.0) + took
		for name in sums: add.call("gpu: " + name, sums[name])
	print("BENCH ", " ".join(a.slice(0, 5)), " | ", RenderingServer.get_video_adapter_name(), " ", RenderingServer.get_current_rendering_driver_name(), ", screen at %d%%" % roundi(100 * DisplayServer.screen_get_scale()))
	for what in found:
		# What did not run in a frame took no time in it.
		while found[what].size() < FRAMES: found[what].append(0.0)
		var m := median(found[what])
		if m > 0.03 or not what.begins_with("gpu:"): print("BENCH   %s: %.3f" % [what, m])
	if budget > 0.0:
		var late: int = found["gpu whole"].filter(func(took): return took > budget).size()
		print("BENCH   budget %.2f ms, %d of %d frames took longer" % [budget, late, FRAMES])
	print("BENCH   draws %d, triangles %d" % [RenderingServer.viewport_get_render_info(rid, RenderingServer.VIEWPORT_RENDER_INFO_TYPE_VISIBLE, RenderingServer.VIEWPORT_RENDER_INFO_DRAW_CALLS_IN_FRAME), RenderingServer.viewport_get_render_info(rid, RenderingServer.VIEWPORT_RENDER_INFO_TYPE_VISIBLE, RenderingServer.VIEWPORT_RENDER_INFO_PRIMITIVES_IN_FRAME)])
	var pieces := Vector4i.ZERO
	# Those which look alike are drawn as one, and each counts all of them.
	if shown: pieces = shown[0].drawn()
	print("BENCH   video memory %.1f MiB" % (RenderingServer.get_rendering_info(RenderingServer.RENDERING_INFO_VIDEO_MEM_USED) / 1048576.0))
	print("BENCH   pieces %d, triangles of ours %d, of the shadows %d and %d" % [pieces.x, pieces.y, pieces.z, pieces.w])
	if a.size() > 5: view.get_texture().get_image().save_png(a[5])
	view.queue_free()
	await process_frame
	quit()
