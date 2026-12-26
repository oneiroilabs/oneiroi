# Finds what is under points of a picture and compares that with the picture: -s pick.gd
extends SceneTree

const SIZE := Vector2i(480, 270)
# Pixels between the points which are asked for.
const STEP := 15

var view: SubViewport
var camera: Camera3D
var failed := 0


func _init() -> void:
	view = SubViewport.new()
	view.size = SIZE
	view.own_world_3d = true
	view.render_target_update_mode = SubViewport.UPDATE_ALWAYS
	root.add_child(view)
	var environment := Environment.new()
	environment.background_mode = Environment.BG_COLOR
	environment.background_color = Color.BLACK
	environment.ambient_light_source = Environment.AMBIENT_SOURCE_COLOR
	environment.ambient_light_color = Color.WHITE
	var world := WorldEnvironment.new()
	world.environment = environment
	view.add_child(world)
	camera = Camera3D.new()
	camera.fov = 45
	view.add_child(camera)

	# Drawn as one, one half behind the other, one mirrored and one hidden in front of them.
	for flat in [false, true]:
		camera.projection = Camera3D.PROJECTION_ORTHOGONAL if flat else Camera3D.PROJECTION_PERSPECTIVE
		camera.size = 3.0
		var places := {
			show("sphere", Transform3D(Basis.from_scale(Vector3.ONE * 0.6), Vector3(-0.3, 0, 0))): 0.6,
			show("sphere", Transform3D(Basis.from_scale(Vector3(-0.8, 0.8, 0.8)), Vector3(0.4, 0.2, -1))): 0.8,
		}
		var hidden := show("sphere", Transform3D(Basis(), Vector3(0, 0, 1)))
		hidden.visible = false
		var hits := await compare("spheres" + (" without perspective" if flat else ""), Vector3(0, 1, 3), Vector3.ZERO)
		for at in hits:
			var origin := camera.project_ray_origin(at)
			var ray := camera.project_ray_normal(at)
			# Which one is hit first, and where.
			var closest: Node3D = null
			var near := INF
			var most := 0.0
			for sphere in places:
				var to: Vector3 = sphere.position - origin
				var along := to.dot(ray)
				var inside: float = places[sphere] ** 2 - (to.length_squared() - along ** 2)
				if inside > 0.01 and along - sqrt(inside) < near:
					near = along - sqrt(inside)
					closest = sphere
					# About half a pixel off along a step and half a one across, which
					# is further along the ray the flatter that hits.
					var pixel := (3.0 if flat else 2 * near * tan(deg_to_rad(22.5))) / SIZE.y
					most = 1.25 * pixel * places[sphere] / sqrt(inside)
			if closest == null:
				continue
			var node: Node = instance_from_id(hits[at][0]) if hits[at][0] else null
			if node != closest and node != null:
				fail("%s: another sphere is hit" % at)
			elif node != null and hits[at][1].distance_to(origin + ray * near) > most:
				fail("%s: hit at %s and not %s" % [at, hits[at][1], origin + ray * near])
		for sphere in places:
			sphere.free()
		hidden.free()
	camera.projection = Camera3D.PROJECTION_PERSPECTIVE

	var fence := show("fence", Transform3D(Basis(Vector3.UP, 0.4), Vector3(0.2, 0, 0)))
	await compare("fence", Vector3(1, 0.9, 1.6), Vector3(0, 0.6, 0))
	fence.free()
	var scattered := show("scattered", Transform3D())
	await compare("scattered", Vector3(0, 2, 3), Vector3.ZERO)
	scattered.free()
	# Of references in places each view has its own, and all of them are of one node.
	var other := show("sphere", Transform3D(Basis.from_scale(Vector3.ONE * 0.5), Vector3(-0.8, 0.2, 0.8)))
	var wall := show("wall", Transform3D(Basis.from_euler(Vector3(0.1, 0.3, 0)), Vector3.ZERO))
	var hits := await compare("wall", Vector3(0, 0, 6), Vector3.ZERO)
	var found := {}
	for at in hits:
		found[hits[at][0]] = true
	if not (found.has(wall.get_instance_id()) and found.has(other.get_instance_id())):
		fail("only some of the wall and the sphere in front of it are hit")
	# Godot has to quit without a crash while an answer is still to come.
	ClassDB.class_call_static("OneiroiCheck", "pick", camera, Vector2(SIZE) / 2, func(_node: int, _point: Vector3) -> void: pass)
	quit(mini(failed, 1))


func show(graph: String, at: Transform3D) -> Node3D:
	var shown: Node3D = ClassDB.instantiate("OneiroiInstance")
	shown.library = ClassDB.class_call_static("OneiroiCheck", "example", graph)
	shown.transform = at
	view.add_child(shown)
	return shown


# Something has to be hit exactly where something is drawn. Returns the hits by the point.
func compare(what: String, eye: Vector3, target: Vector3) -> Dictionary:
	camera.look_at_from_position(eye, target)
	for _frame in 30:
		await process_frame
	await RenderingServer.frame_post_draw
	var picture := view.get_texture().get_image()
	var hits := {}
	for x in range(STEP / 2, SIZE.x, STEP):
		for y in range(STEP / 2, SIZE.y, STEP):
			# Its middle.
			var at := Vector2(x + 0.5, y + 0.5)
			ClassDB.class_call_static("OneiroiCheck", "pick", camera, at, func(node: int, point: Vector3) -> void: hits[at] = [node, point])
	var asked := range(STEP / 2, SIZE.x, STEP).size() * range(STEP / 2, SIZE.y, STEP).size()
	for _frame in 20:
		if hits.size() == asked:
			break
		await process_frame
	if hits.size() != asked:
		fail("%s: %d of %d answers came" % [what, hits.size(), asked])
	var drawn := 0
	for at: Vector2 in hits:
		var around := 0
		for x in range(-1, 2):
			for y in range(-1, 2):
				var pixel := (Vector2i(at) + Vector2i(x, y)).clamp(Vector2i.ZERO, SIZE - Vector2i.ONE)
				around += int(picture.get_pixelv(pixel).get_luminance() > 0.004)
		# At an edge it is one or the other.
		if around > 0 and around < 9:
			continue
		drawn += int(around == 9)
		if (hits[at][0] != 0) != (around == 9):
			fail("%s: %s is %s, but %s" % [what, at, "drawn" if around == 9 else "empty", "hit" if hits[at][0] else "not hit"])
	print("%s: %d of %d points are on it" % [what, drawn, asked])
	if drawn < 5:
		fail(what + " is hardly drawn")
	return hits


func fail(what: String) -> void:
	failed += 1
	if failed < 20:
		printerr("FAILED: ", what)
