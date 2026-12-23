# Takes a picture of an example graph: -s shot.gd -- <graph> <file> [eye x y z, target x y z]
extends SceneTree


func _init() -> void:
	var args := OS.get_cmdline_user_args()
	var numbers := []
	for i in range(2, args.size()):
		numbers.append(float(args[i]))
	if numbers.size() < 6:
		numbers = {
			"sphere": [0, 1, 3, 0, 0, 0], "fence": [2, 1.6, 4, 0, 0.6, 0],
			"palace": [6, 5, 16, 0, 3, 0], "meadow": [8, 5, 12, 0, 0, 0],
		}[args[0]]
	var view := SubViewport.new()
	view.size = Vector2i(960, 540)
	view.own_world_3d = true
	view.render_target_update_mode = SubViewport.UPDATE_ALWAYS
	root.add_child(view)
	var environment := Environment.new()
	environment.background_mode = Environment.BG_COLOR
	environment.background_color = Color(0.35, 0.4, 0.45)
	environment.ambient_light_source = Environment.AMBIENT_SOURCE_COLOR
	environment.ambient_light_color = Color(0.3, 0.3, 0.35)
	var world := WorldEnvironment.new()
	world.environment = environment
	view.add_child(world)
	var sun := DirectionalLight3D.new()
	sun.shadow_enabled = true
	view.add_child(sun)
	sun.look_at_from_position(Vector3(2, 3, 2), Vector3.ZERO)
	var camera := Camera3D.new()
	camera.fov = 45
	view.add_child(camera)
	camera.look_at_from_position(Vector3(numbers[0], numbers[1], numbers[2]), Vector3(numbers[3], numbers[4], numbers[5]))
	var shown: Node3D = ClassDB.instantiate("OneiroiInstance")
	shown.library = ClassDB.class_call_static("OneiroiCheck", "example", args[0])
	view.add_child(shown)
	for i in 4:
		await process_frame
	await RenderingServer.frame_post_draw
	view.get_texture().get_image().save_png(args[1])
	print(args[0], " ", shown.drawn())
	view.queue_free()
	await process_frame
	quit()
