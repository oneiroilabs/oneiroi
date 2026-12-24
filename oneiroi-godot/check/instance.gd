# Libraries as files, and the node which shows their graphs, see Design > Godot in the
# book: -s instance.gd
extends SceneTree

const FILE := "user://check.oni"
const SCENE := "user://check.tscn"

var failed := 0


func _init() -> void:
	if not ClassDB.class_exists("OneiroiCheck"):
		printerr("Build the plugin with --features check first")
		quit(1)
		return
	var camera := Camera3D.new()
	camera.position = Vector3(0, 0, 8)
	root.add_child(camera)

	# A file is read as it was written.
	var fence := example("fence")
	same(ResourceSaver.save(fence, FILE), OK, "saving")
	var loaded: Resource = ResourceLoader.load(FILE, "", ResourceLoader.CACHE_MODE_IGNORE)
	same(loaded.graphs(), PackedStringArray(["fence"]), "the graphs of the file")
	same(loaded.json, fence.json, "the text of the file")

	# Its parameters are properties, as the graph describes them.
	loaded = load(FILE)
	var node: Node3D = ClassDB.instantiate("OneiroiInstance")
	node.library = loaded
	root.add_child(node)
	same(node.get("parameters/height"), 1.6, "a default")
	node.library = example("sphere")
	same(hint(node, "parameters/radius"), "0,100,0.001,or_greater,hide_slider,suffix:m", "what a radius is")
	node.library = loaded
	await frames()
	var few: Vector4i = node.drawn()
	check(few.x > 0, "the fence is drawn")

	# A longer fence has more parts. What is set is kept in the scene.
	node.set("parameters/length", 8)
	node.set("parameters/height", 1.6)
	node.set("parameters/height", "high")
	node.set("parameters/unknown", 3)
	await frames()
	var many: Vector4i = node.drawn()
	check(many.x > few.x, "a longer fence is drawn")
	var packed := PackedScene.new()
	same(packed.pack(node), OK, "packing")
	same(ResourceSaver.save(packed, SCENE), OK, "saving the scene")
	var text := FileAccess.get_file_as_string(SCENE)
	check(text.contains("parameters/length = 8.0"), "the scene has what was set")
	check(not text.contains("parameters/height"), "the scene has no default")
	check(text.contains("parameters/unknown = 3"), "the scene keeps what the graph lost")
	check(text.contains("check.oni"), "the scene has the path of the library")
	var again: Node3D = load(SCENE).instantiate()
	root.add_child(again)
	await frames()
	same(again.drawn(), many * 2, "the fence of the scene, drawn together with the first")

	# What is hidden or gone is not drawn, and comes back.
	again.queue_free()
	node.hide()
	await frames()
	node.show()
	root.remove_child(node)
	await frames()
	same(node.drawn(), Vector4i.ZERO, "a node outside of the tree")
	root.add_child(node)
	await frames()
	same(node.drawn(), many, "a node which is back")

	# The library changes under it. What was set to a default follows the graph.
	loaded.json = fence.json.replace("1.6", "2.5")
	await frames()
	same(node.get("parameters/height"), 2.5, "a default which changed")
	same(node.get("parameters/length"), 8, "what was set")
	same(node.drawn().x > 0, true, "the changed graph is drawn")

	# Another graph has other parameters.
	node.library = example("palace")
	await frames()
	same(node.get("parameters/bays"), 5.0, "a parameter of the palace")
	check(node.drawn().x > 0, "the palace is drawn")
	node.graph = "window"
	await frames()
	check(node.drawn().x > 0, "a window is drawn")

	node.queue_free()
	camera.queue_free()
	await process_frame
	print(failed, " failed")
	quit(1 if failed else 0)


func example(graph: String) -> Resource:
	return ClassDB.class_call_static("OneiroiCheck", "example", graph)


func frames() -> void:
	for i in 3:
		await process_frame


func hint(node: Node, property: String) -> String:
	for info in node.get_property_list():
		if info.name == property:
			return info.hint_string
	return "no such property"


func same(made: Variant, expected: Variant, what: String) -> void:
	check(made == expected, "%s: %s, not %s" % [what, made, expected])


func check(good: bool, what: String) -> void:
	if not good:
		failed += 1
		printerr("wrong: ", what)
