# Draws surfaces in Godot and compares them with a mesh of Godot, see Design > Godot in
# the book: -s draw.gd
extends SceneTree

const SIZE := Vector2i(480, 270)
const LOOK := {
	"fence": [Vector3(2, 1.6, 4), Vector3(0, 0.6, 0)],
	"palace": [Vector3(6, 5, 16), Vector3(0, 3, 0)],
	"meadow": [Vector3(8, 5, 12), Vector3.ZERO],
}
const EYE := Vector3(0, 1, 3)

# Of a surface without a material.
const GRAY := 0.8

var view: SubViewport
var camera: Camera3D
var failed := 0


func _init() -> void:
	if not ClassDB.class_exists("OneiroiCheck"):
		printerr("Build the plugin with --features check first")
		quit(1)
		return
	view = SubViewport.new()
	view.size = SIZE
	view.own_world_3d = true
	view.render_target_update_mode = SubViewport.UPDATE_ALWAYS
	root.add_child(view)
	var environment := Environment.new()
	environment.background_mode = Environment.BG_COLOR
	environment.background_color = Color.BLACK
	environment.ambient_light_source = Environment.AMBIENT_SOURCE_COLOR
	environment.ambient_light_color = Color(0.3, 0.3, 0.35)
	var world := WorldEnvironment.new()
	world.environment = environment
	view.add_child(world)
	var sun := DirectionalLight3D.new()
	sun.shadow_enabled = true
	view.add_child(sun)
	sun.look_at_from_position(Vector3(2, 3, 2), Vector3.ZERO)
	camera = Camera3D.new()
	camera.fov = 45
	view.add_child(camera)

	var turned := Basis(Vector3(1, 1, 0).normalized(), 0.7)
	var small := Transform3D(turned.scaled(Vector3(0.5, 0.5, 0.5)), Vector3(0.3, 0, 0))
	await spheres("a sphere", [small])
	# Several are drawn as one, wherever and however stretched or mirrored they are.
	await spheres("spheres", [
		small.scaled_local(Vector3(0.6, 0.6, 0.6)),
		Transform3D(turned.scaled(Vector3(0.2, 0.5, 0.3)), Vector3(-0.7, 0, 0.3)),
		Transform3D(turned.scaled(Vector3(-0.3, 0.3, 0.3)), Vector3(1, 0.2, -0.4)),
	])
	for graph in LOOK:
		var shown := show(graph)
		var picture := await look(LOOK[graph][0], LOOK[graph][1])
		var part := covered(picture)
		var drawn: Vector4i = shown.drawn()
		print(graph, " ", drawn, ", covers ", part)
		# Nothing is beside what the shadows see, but far away they are as coarse.
		if drawn.w > 4 * drawn.y:
			fail("the shadows of " + graph + " are drawn too fine")
		if part < 0.02:
			fail(graph + " is not drawn")
		shown.queue_free()
		await process_frame
	view.queue_free()
	await process_frame
	quit(1 if failed else 0)


# Have to look like the spheres of Godot: where they are, which way they face, and the
# shadows they throw on a floor. Moved and turned, as their nodes are.
func spheres(what: String, places: Array) -> void:
	var floor_mesh := PlaneMesh.new()
	floor_mesh.size = Vector2(6, 6)
	var ground := MeshInstance3D.new()
	ground.mesh = floor_mesh
	ground.position.y = -0.6
	view.add_child(ground)

	# Shown somewhere else first, so they have to follow their nodes.
	var shown := places.map(func(_at): return show("sphere"))
	await look(EYE, Vector3.ZERO)
	for i in places.size():
		shown[i].transform = places[i]
	var ours := await look(EYE, Vector3.ZERO)
	for node in shown:
		node.queue_free()
	await process_frame
	var without := await look(EYE, Vector3.ZERO)

	var mesh := SphereMesh.new()
	mesh.radius = 1
	mesh.height = 2
	mesh.radial_segments = 128
	mesh.rings = 64
	var material := StandardMaterial3D.new()
	material.albedo_color = Color(GRAY, GRAY, GRAY).linear_to_srgb()
	material.roughness = 0.5
	mesh.material = material
	var theirs := places.map(func(at):
		var node := MeshInstance3D.new()
		node.mesh = mesh
		node.transform = at
		view.add_child(node)
		return node)
	var expected := await look(EYE, Vector3.ZERO)

	var off := apart(ours, expected)
	var seen := apart(without, expected)
	print(what, ": ", off, " of the pixels differ, ", seen, " without it")
	# What differs are pixels along the outlines.
	if seen < 0.05 or off > 0.08 * seen:
		ours.save_png("user://ours.png")
		expected.save_png("user://expected.png")
		fail(what + " does not look like in Godot")
	for node in theirs:
		node.queue_free()
	ground.queue_free()
	await process_frame


func show(graph: String, at := Transform3D.IDENTITY) -> Node3D:
	var shown: Node3D = ClassDB.instantiate("OneiroiInstance")
	shown.library = ClassDB.class_call_static("OneiroiCheck", "example", graph)
	shown.transform = at
	view.add_child(shown)
	return shown


func look(eye: Vector3, target: Vector3) -> Image:
	camera.look_at_from_position(eye, target)
	for i in 3:
		await process_frame
	await RenderingServer.frame_post_draw
	return view.get_texture().get_image()


# Which part of the pixels differs by more than how colors are rounded.
func apart(a: Image, b: Image) -> float:
	var off := 0
	for y in SIZE.y:
		for x in SIZE.x:
			var p := a.get_pixel(x, y)
			var q := b.get_pixel(x, y)
			if maxf(absf(p.r - q.r), maxf(absf(p.g - q.g), absf(p.b - q.b))) > 0.03:
				off += 1
	return float(off) / (SIZE.x * SIZE.y)


func covered(picture: Image) -> float:
	var black := Image.create_empty(SIZE.x, SIZE.y, false, picture.get_format())
	return apart(picture, black)


func fail(what: String) -> void:
	failed += 1
	printerr(what)
