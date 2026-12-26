# Holds a budget for the time of a frame, see Design > Godot in the book: -s budget.gd
extends SceneTree

const SETTING := "oneiroi/drawing/frame_budget_ms"

var view: SubViewport
var camera: Camera3D
var shown: Node3D


func _init() -> void:
	if not ClassDB.class_exists("OneiroiCheck"):
		printerr("Build the plugin with --features check first")
		quit(1)
		return
	if ProjectSettings.get_setting(SETTING) != 0.0:
		printerr("a project has a budget without asking for one")
		quit(1)
		return
	view = SubViewport.new()
	view.size = Vector2i(960, 540)
	view.own_world_3d = true
	view.render_target_update_mode = SubViewport.UPDATE_ALWAYS
	root.add_child(view)
	camera = Camera3D.new()
	view.add_child(camera)
	camera.look_at_from_position(Vector3(2, 1.6, 4), Vector3(0, 0.6, 0))
	shown = ClassDB.instantiate("OneiroiInstance")
	shown.library = ClassDB.class_call_static("OneiroiCheck", "example", "fence")
	view.add_child(shown)
	var usual := await triangles(0.0)
	# No device is done with a frame in a microsecond, and every one is in a minute.
	var coarser := await triangles(0.001)
	var held := await triangles(60000.0)
	await triangles(0.001)
	var without := await triangles(0.0)
	print("triangles %d, over the budget %d, within it %d, without one again %d" % [usual, coarser, held, without])
	if usual == 0 or coarser >= usual or held != usual or without != usual:
		printerr("a budget is not held")
		quit(1)
		return
	quit()


# What is drawn once `budget` had time to act, with a camera which moves a little.
func triangles(budget: float) -> int:
	ProjectSettings.set_setting(SETTING, budget)
	var start := Time.get_ticks_msec()
	var frame := 0
	var from := camera.position
	while Time.get_ticks_msec() - start < 4000 or frame < 30:
		camera.position = from + Vector3(0.0001 * (frame % 2), 0, 0)
		frame += 1
		await process_frame
	camera.position = from
	for i in 4: await process_frame
	return shown.drawn().y
