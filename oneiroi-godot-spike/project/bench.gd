extends SceneTree
# Times one scene and prints medians in ms, for the same spheres, camera and
# sun as `light_bench` of oneiroi-bevy.
#   Godot --path project --gpu-profile --disable-vsync --script bench.gd -- <scene> <who> <count> <shadows|sun> [picture.png]
# scene: sphere, fence or palace. who: ours, meshes (a MeshInstance3D each,
# sphere only) or none (what Godot needs without them).

const FRAMES := 300
const WARM_SECONDS := 4.0

func median(values: Array) -> float:
	values.sort()
	return values[(values.size() - 1) / 2] if values.size() else -1.0

func _init():
	var a = OS.get_cmdline_user_args()
	var count := int(a[2])
	var side := ceilf(sqrt(count))
	var spacing := {"sphere": 2.5, "fence": 6.0, "palace": 60.0}[a[0]] as float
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
	camera.far = 1000
	view.add_child(camera)
	if a[0] == "palace":
		camera.look_at_from_position(Vector3(6, 5, 16), Vector3(0, 3, 0))
	elif count == 1 and a[0] == "sphere":
		camera.look_at_from_position(Vector3(0, 0, 1.2), Vector3.ZERO)
	elif count == 1:
		camera.look_at_from_position(Vector3(2, 1.6, 4), Vector3(0, 0.6, 0))
	else:
		var far := side * spacing / 2.5
		camera.look_at_from_position(Vector3(0, far * 2.0, far * 2.2), Vector3.ZERO)
	var shown: Node3D
	if a[1] == "ours":
		shown = ClassDB.instantiate("OneiroiSurfaces")
		shown.graph = a[0]
		shown.copies = count
		shown.spacing = spacing
		view.add_child(shown)
	elif a[1] == "meshes":
		var mesh := SphereMesh.new()
		mesh.radial_segments = 64
		mesh.rings = 32
		mesh.radius = 1.0
		mesh.height = 2.0
		mesh.material = StandardMaterial3D.new()
		for i in count:
			var it := MeshInstance3D.new()
			it.mesh = mesh
			var half := (side - 1) / 2
			it.position = Vector3((i % int(side) - half) * spacing, 0, (i / int(side) - half) * spacing)
			view.add_child(it)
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
	for frame in FRAMES:
		await process_frame
		var now := Time.get_ticks_usec()
		add.call("frame", (now - last) / 1000.0)
		last = now
		add.call("cpu setup", RenderingServer.get_frame_setup_time_cpu())
		add.call("cpu viewport", RenderingServer.viewport_get_measured_render_time_cpu(rid))
		add.call("gpu viewport", RenderingServer.viewport_get_measured_render_time_gpu(rid))
		var sums := {}
		for i in rd.get_captured_timestamps_count() - 1:
			var name := rd.get_captured_timestamp_name(i).strip_edges()
			var took := (rd.get_captured_timestamp_gpu_time(i + 1) - rd.get_captured_timestamp_gpu_time(i)) / 1e6
			sums[name] = sums.get(name, 0.0) + took
		for name in sums: add.call("gpu: " + name, sums[name])
	print("BENCH ", " ".join(a.slice(0, 4)), " | ", RenderingServer.get_video_adapter_name(), " ", RenderingServer.get_current_rendering_driver_name())
	for what in found:
		var m := median(found[what])
		if m > 0.03 or not what.begins_with("gpu:"): print("BENCH   %s: %.3f" % [what, m])
	print("BENCH   draws %d, triangles %d" % [RenderingServer.viewport_get_render_info(rid, RenderingServer.VIEWPORT_RENDER_INFO_TYPE_VISIBLE, RenderingServer.VIEWPORT_RENDER_INFO_DRAW_CALLS_IN_FRAME), RenderingServer.viewport_get_render_info(rid, RenderingServer.VIEWPORT_RENDER_INFO_TYPE_VISIBLE, RenderingServer.VIEWPORT_RENDER_INFO_PRIMITIVES_IN_FRAME)])
	if a[1] == "ours": print("BENCH   pieces per detail ", shown.drawn())
	if a.size() > 4: view.get_texture().get_image().save_png(a[4])
	quit()
