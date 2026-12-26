# Draws surfaces in Godot and compares them with a mesh of Godot, see Design > Godot in
# the book: -s draw.gd [-- what is drawn, all if none is named]
extends SceneTree

const SIZE := Vector2i(480, 270)
const LOOK := {
	"fence": [Vector3(2, 1.6, 4), Vector3(0, 0.6, 0)],
	"palace": [Vector3(6, 5, 16), Vector3(0, 3, 0)],
	"meadow": [Vector3(8, 5, 12), Vector3.ZERO],
}
const EYE := Vector3(0, 1, 3)
# Where a whole sphere has the same grid of steps.
const FAR := Vector3(0, 2, 6)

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
	# Far away each is one instance with all of its patches.
	await spheres("far spheres", [
		small.scaled_local(Vector3(0.6, 0.6, 0.6)),
		Transform3D(turned.scaled(Vector3(0.2, 0.5, 0.3)), Vector3(-0.7, 0, 0.3)),
		Transform3D(turned.scaled(Vector3(-0.3, 0.3, 0.3)), Vector3(1, 0.2, -0.4)),
	], "sphere", [], [], 0.25, FAR)
	# Other colors and images, still drawn as one.
	var row := [-1.0, 0.0, 1.0].map(func(x): return Transform3D(turned.scaled(Vector3.ONE * 0.4), Vector3(x, 0, 0)))
	var colors := [Color(0.8, 0.1, 0.1), Color(0.1, 0.6, 0.2), Color(0.1, 0.2, 0.9)]
	await spheres("colored spheres", row, "colored", colors.map(func(color):
		var material := StandardMaterial3D.new()
		material.albedo_color = color
		material.roughness = 0.5
		return material), colors)
	var pattern := Image.create_empty(64, 64, false, Image.FORMAT_RGB8)
	for x in 64:
		for y in 64:
# Not the same turned or mirrored, and without edges, where a pixel tells little.
			var at := Vector2(x + 0.5, y + 0.5) / 64 * TAU
			pattern.set_pixel(x, y, Color(0.5 + 0.4 * sin(at.x), 0.5 + 0.4 * sin(at.y), 0.5 + 0.4 * sin(2 * at.x + at.y)))
	pattern.generate_mipmaps()
	var painting := ImageTexture.create_from_image(pattern)
	ResourceSaver.save(painting, "user://painted.res")
	var painted := ShaderMaterial.new()
	painted.shader = Shader.new()
	painted.shader.code = """shader_type spatial;
uniform sampler2D painting : source_color, filter_linear_mipmap_anisotropic, repeat_enable;
varying vec3 at;
void vertex() { at = VERTEX; }
void fragment() { ALBEDO = texture(painting, at.xy).rgb; ROUGHNESS = 0.5; }"""
	painted.set_shader_parameter("painting", painting)
	# Its colors change so quickly that the pieces, which are coarser than the mesh of Godot,
	# move them a bit.
	await spheres("painted spheres", row, "painted", [painted, painted, painted], [], 0.2)
	if asked("scattered spheres"):
		await scattered("scattered spheres")
	if asked("far scattered spheres"):
		await scattered("far scattered spheres", FAR)
	if asked("rings"):
		await rings()
	if asked("nested"):
		await nested()
	if asked("beneath"):
		await beneath()
	for graph in LOOK.keys().filter(asked):
		var shown := show(graph)
		var picture := await look(LOOK[graph][0], LOOK[graph][1])
		var part := covered(picture)
		var drawn: Vector4i = shown.drawn()
		print(graph, " ", drawn, ", covers ", part)
		# Nothing is beside what the shadows see, but far away they are as coarse.
		if drawn.w > 4 * drawn.y:
			fail("the shadows of " + graph + " are drawn too fine")
		if part < 0.05:
			fail(graph + " is not drawn")
		shown.queue_free()
		await process_frame
	view.queue_free()
	await process_frame
	quit(1 if failed else 0)


func asked(what: String) -> bool:
	var named := OS.get_cmdline_user_args()
	return named.is_empty() or what in named


# Have to look like the spheres of Godot: where they are, which way they face, and the
# shadows they throw on a floor. Moved and turned, as their nodes are.
func spheres(what: String, places: Array, graph := "sphere", materials := [], colors := [], most := 0.08, eye := EYE) -> void:
	if not asked(what):
		return
	var floor_mesh := PlaneMesh.new()
	floor_mesh.size = Vector2(6, 6)
	var ground := MeshInstance3D.new()
	ground.mesh = floor_mesh
	ground.position.y = -0.6
	view.add_child(ground)

	# Shown somewhere else first, so they have to follow their nodes.
	var shown := places.map(func(_at): return show(graph))
	for i in colors.size():
		shown[i].set("parameters/color", colors[i])
	await look(eye, Vector3.ZERO)
	for i in places.size():
		shown[i].transform = places[i]
	var ours := await look(eye, Vector3.ZERO)
	var drawn: int = shown[0].drawn().x
	if drawn < places.size():
		fail(what + " are not drawn as one")
	if eye == FAR and drawn != places.size():
		fail(what + " are drawn in %d pieces" % drawn)
	for node in shown:
		node.queue_free()
	await process_frame
	var without := await look(eye, Vector3.ZERO)

	var theirs := meshes(places, materials)
	var expected := await look(eye, Vector3.ZERO)
	compare(what, ours, without, expected, most, 0.05 if eye == EYE else 0.02)
	for node in theirs:
		node.queue_free()
	ground.queue_free()
	await process_frame


# References on points which only the view makes have to be where the CPU finds the points, also
# of a node which is moved, turned and scaled, with their shadows.
func scattered(what: String, eye := EYE) -> void:
	var ground := MeshInstance3D.new()
	var floor_mesh := PlaneMesh.new()
	floor_mesh.size = Vector2(6, 6)
	ground.mesh = floor_mesh
	ground.position.y = -0.6
	view.add_child(ground)
	var points: PackedVector3Array = ClassDB.class_call_static("OneiroiCheck", "points")
	var node_at := Transform3D(Basis(Vector3(1, 0.5, 0).normalized(), 0.4).scaled(Vector3.ONE * 1.2), Vector3(0.2, -0.1, 0))

	var shown := show("scattered", node_at)
	var ours := await look(eye, Vector3.ZERO)
	var drawn: int = shown.drawn().x
	if eye == FAR and drawn != points.size():
		fail(what + " are drawn in %d pieces" % drawn)
	shown.queue_free()
	await process_frame
	var without := await look(eye, Vector3.ZERO)
	var theirs := meshes(Array(points).map(func(point):
		return node_at * Transform3D(Basis.from_scale(Vector3.ONE * 0.2), point)))
	var expected := await look(eye, Vector3.ZERO)
	print(points.size(), " points")
	# Of 15 references not one may be missing.
	compare(what, ours, without, expected, 0.12 if eye == EYE else 0.35, 0.05 if eye == EYE else 0.02)
	for node in theirs:
		node.queue_free()
	ground.queue_free()
	await process_frame


# Lines have to be where lines of Godot are, on their own and as references, also of a node
# which moved.
func rings() -> void:
	var node_at := Transform3D(Basis(Vector3(1, 0.5, 0).normalized(), 0.4), Vector3(0.2, -0.1, 0))
	var shown := show("rings")
	await look(EYE, Vector3.ZERO)
	shown.transform = node_at
	var ours := await look(EYE, Vector3.ZERO)
	shown.queue_free()
	await process_frame
	var without := await look(EYE, Vector3.ZERO)

	var circles := [Transform3D.IDENTITY]
	for x in [-1, 0, 1]:
		for z in [-0.5, 0.5]:
			circles.append(Transform3D(Basis.from_scale(Vector3.ONE * 0.3), Vector3(x, 0, z)))
	var points := PackedVector3Array()
	for circle in circles:
		for step in 64:
			for end in [step, step + 1]:
				var angle: float = end / 64.0 * TAU
				points.append(node_at * circle * Vector3(cos(angle), sin(angle), 0))
	var arrays := []
	arrays.resize(Mesh.ARRAY_MAX)
	arrays[Mesh.ARRAY_VERTEX] = points
	var lines := ArrayMesh.new()
	lines.add_surface_from_arrays(Mesh.PRIMITIVE_LINES, arrays)
	var material := StandardMaterial3D.new()
	material.shading_mode = BaseMaterial3D.SHADING_MODE_UNSHADED
	material.albedo_color = Color(0.8, 0.7, 0.6).linear_to_srgb()
	var node := MeshInstance3D.new()
	node.mesh = lines
	node.material_override = material
	view.add_child(node)
	var expected := await look(EYE, Vector3.ZERO)
	# A line is only a pixel wide, and may round to the one beside.
	compare("rings", ours, without, expected, 0.05, 0.01)
	node.queue_free()
	await process_frame


# References to references have to look the same whether they are kept as places of a block or with
# a row each, also of nodes which are turned, stretched and mirrored, and their shadows.
func nested() -> void:
	var ground := MeshInstance3D.new()
	ground.mesh = QuadMesh.new()
	ground.mesh.size = Vector2(6, 6)
	ground.position.z = -1
	view.add_child(ground)
	var turned := Basis.from_euler(Vector3(0.4, 0.2, 0.3))
	var places := [
		Transform3D(Basis(), Vector3(0, 0.1, -0.3)),
		Transform3D(turned * Basis.from_scale(Vector3(0.9, 1.6, 1.2)), Vector3(0.2, 0.1, -0.3)),
		Transform3D(turned * Basis.from_scale(Vector3(-1.3, 1, 1.1)), Vector3(-0.1, 0.1, -0.3)),
		# Small ones, which are thinned out.
		Transform3D(Basis.from_scale(Vector3.ONE * 0.1), Vector3(0, 0.1, -0.3)),
		Transform3D(turned * Basis.from_scale(Vector3(-0.1, 0.13, 0.12)), Vector3(0, 0.1, -0.3)),
	]
	for graph in ["wall", "chains"]:
		var pictures := {}
		for in_places in [false, true]:
			ClassDB.class_call_static("OneiroiCheck", "restart", in_places)
			var shown := show(graph)
			await process_frame
			var kept: Vector3i = ClassDB.class_call_static("OneiroiCheck", "kept", shown)
			if kept != (Vector3i(0, 300, 300) if in_places else Vector3i(0, 0, 90000)):
				fail("%s is kept in %s rows" % [graph, kept])
			# Godot has other pipelines for what is mirrored, and leaves it out until they are
			# compiled.
			shown.transform = places[2]
			await look(Vector3(0, 0, 6), Vector3.ZERO)
			await create_timer(0.5).timeout
			pictures[in_places] = []
			for at in places:
				shown.transform = at
				pictures[in_places].append(await look(Vector3(0, 0, 6), Vector3.ZERO))
				print(graph, " ", in_places, " ", shown.drawn())
			shown.free()
			await process_frame
		for i in places.size():
			var single: Image = pictures[false][i]
			var ours: Image = pictures[true][i]
			var small: bool = i >= 3 and graph == "wall"
			var off := unlike(ours, single) if small else apart(ours, single)
			var seen := unlike(single, pictures[false][7 - i]) if small else apart(single, pictures[false][(i + 1) % places.size()])
			print("%s, place %d: %f off, %f from the next one" % [graph, i, off, seen])
			if off > (0.05 if small else 0.1 * seen) or (not small and seen < 0.01):
				ours.save_png("user://ours.png")
				single.save_png("user://expected.png")
				fail("%s looks different in places" % graph)
	ground.queue_free()

	# Of a billion only those below the camera are seen, which are as those of a small grid.
	var lattices := []
	for graph in ["lattice", "deep"]:
		var shown := show(graph)
		lattices.append(await look(Vector3(0.1, 3, 0.2), Vector3(0, 0, 0.1)))
		print(graph, " ", shown.drawn())
		if graph == "deep":
			var kept: Vector3i = ClassDB.class_call_static("OneiroiCheck", "kept", shown)
			if kept != Vector3i(1024, 16384, 64):
				fail("deep is kept in %s rows" % kept)
		shown.free()
		await process_frame
	var off := apart(lattices[1], lattices[0])
	print("deep: %f off, covers %f" % [off, covered(lattices[0])])
	if off > 0.01 or covered(lattices[0]) < 0.1:
		lattices[1].save_png("user://ours.png")
		lattices[0].save_png("user://expected.png")
		fail("places in places look different")


# Far references which are enlarged, as they stand for others, stay as low as they are: a plate
# right above them is neither covered nor in their shadow.
func beneath() -> void:
	var plate := MeshInstance3D.new()
	plate.mesh = PlaneMesh.new()
	plate.mesh.size = Vector2(16, 16)
	plate.position.y = 0.14
	view.add_child(plate)
	var eye := Vector3(5, 50, 10)
	var alone := await look(eye, Vector3.ZERO)
	var shown := show("deep")
	var ours := await look(eye, Vector3.ZERO)
	# Within the plate, and beside it.
	var inside := Rect2i(SIZE / 2 - Vector2i(35, 35), Vector2i(70, 70))
	var beside := Rect2i(20, 100, 70, 70)
	var other := [inside, beside].map(func(part: Rect2i):
		return 1.0 - same(ours.get_region(part), alone.get_region(part)))
	print("beneath: %f of the plate and %f beside it look different, %s" % [other[0], other[1], shown.drawn()])
	# A few pixels, where the detail of a cone is coarse.
	if other[0] > 0.01 or other[1] < 0.1:
		ours.save_png("user://ours.png")
		alone.save_png("user://expected.png")
		fail("references come out of what is above them")
	shown.free()
	plate.queue_free()
	await process_frame


# The part of the pixels which are alike in two pictures.
func same(a: Image, b: Image) -> float:
	var alike := 0
	for y in a.get_height():
		for x in a.get_width():
			if absf(a.get_pixel(x, y).get_luminance() - b.get_pixel(x, y).get_luminance()) < 0.05:
				alike += 1
	return float(alike) / (a.get_width() * a.get_height())


# How far apart the brightness of the parts of two pictures is at most.
func unlike(a: Image, b: Image) -> float:
	# Hundreds of references each: others are left out in both.
	const PART := 90
	var most := 0.0
	for y in range(0, SIZE.y - PART + 1, PART):
		for x in range(0, SIZE.x - PART + 1, PART):
			var sums := [a, b].map(func(picture: Image):
				var sum := 0.0
				for at in PART * PART:
					sum += picture.get_pixel(x + at % PART, y + at / PART).get_luminance()
				return sum / (PART * PART))
			most = maxf(most, absf(sums[0] - sums[1]))
	return most


# Spheres of Godot, gray ones if no materials are given.
func meshes(places: Array, materials := []) -> Array:
	var mesh := SphereMesh.new()
	mesh.radius = 1
	mesh.height = 2
	mesh.radial_segments = 128
	mesh.rings = 64
	var material := StandardMaterial3D.new()
	material.albedo_color = Color(GRAY, GRAY, GRAY).linear_to_srgb()
	material.roughness = 0.5
	return range(places.size()).map(func(i):
		var node := MeshInstance3D.new()
		node.mesh = mesh
		node.material_override = material if materials.is_empty() else materials[i]
		node.transform = places[i]
		view.add_child(node)
		return node)


func compare(what: String, ours: Image, without: Image, expected: Image, most: float, least := 0.05) -> void:
	var off := apart(ours, expected)
	var seen := apart(without, expected)
	print(what, ": ", off, " of the pixels differ, ", seen, " without it")
	# What differs are pixels along the outlines.
	if seen < least or off > most * seen:
		ours.save_png("user://ours.png")
		expected.save_png("user://expected.png")
		fail(what + " does not look like in Godot")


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
