# The node editor within the editor of Godot, see Design > Godot in the book:
# godot --editor --path check -- check-editor [picture.png]
@tool
extends EditorPlugin

const FILE := "res://check_editor.oni"

var failed := 0


func _enter_tree() -> void:
	if "check-editor" in OS.get_cmdline_user_args():
		run.call_deferred()


func run() -> void:
	await frames(20)
	same(ResourceSaver.save(ClassDB.class_call_static("OneiroiCheck", "example", "fence"), FILE), OK, "saving")
	var library: Resource = load(FILE)
	var saved: String = library.json

	# A scene which shows the graph.
	var scene := Node3D.new()
	scene.name = "Scene"
	var instance: Node3D = ClassDB.instantiate("OneiroiInstance")
	instance.name = "Fence"
	scene.add_child(instance)
	instance.owner = scene
	instance.library = library
	var packed := PackedScene.new()
	packed.pack(scene)
	scene.free()
	ResourceSaver.save(packed, "res://check_editor.tscn")
	EditorInterface.open_scene_from_path("res://check_editor.tscn")
	await frames(5)
	instance = EditorInterface.get_edited_scene_root().get_node("Fence")

	# Picking the file opens the first graph.
	EditorInterface.edit_resource(library)
	await frames(5)
	var editors := EditorInterface.get_base_control().find_children("*", "OneiroiGraphEditor", true, false)
	same(editors.size(), 1, "one editor")
	var editor: GraphEdit = editors[0]
	check(editor.is_visible_in_tree(), "the dock is shown")
	var before := nodes(editor)
	var wires := editor.get_connection_list().size()
	check(before.size() > 5 and wires > 5, "nodes and wires are shown")
	var all: Rect2 = editor.get_node(str(before[0])).get_global_rect()
	for name in before:
		var shown: GraphNode = editor.get_node(str(name))
		all = all.merge(Rect2(shown.global_position, shown.size * editor.zoom))
	var middle := all.get_center() - editor.get_global_rect().get_center()
	check(middle.length() < 60, "the view is on the middle of them, %s away" % middle)
	same(library.json, saved, "opening changes nothing")

	# A node is added and linked, and every step is taken back by Godot.
	var history := EditorInterface.get_editor_undo_redo()
	var undo := history.get_history_undo_redo(history.get_object_history_id(library))
	var circle: int = editor.add("Circle", Vector2(-300, 400))
	var sweep: int = editor.add("Sweep", Vector2(0, 400))
	check(circle >= 0 and sweep >= 0, "nodes are added")
	same(nodes(editor).size(), before.size() + 2, "they are shown")
	check(editor.link(circle, "circle", sweep, "profile"), "a circle is a profile")
	same(editor.get_connection_list().size(), wires + 1, "the wire is shown")
	check(not editor.link(sweep, "surface", sweep, "profile"), "a surface is no profile")
	var linked: String = library.json
	undo.undo()
	await frames(2)
	same(editor.get_connection_list().size(), wires, "the wire is taken back")
	undo.undo()
	undo.undo()
	await frames(2)
	same(nodes(editor), before, "the nodes are taken back")
	same(library.json, saved, "the library is as it was")
	for _step in 3:
		undo.redo()
	await frames(2)
	same(library.json, linked, "all of it is made again")
	same(editor.get_connection_list().size(), wires + 1, "with its wire")

	# What the interface of Godot asks for: moving and deleting.
	var moved: GraphNode = editor.get_node(str(circle))
	moved.position_offset += Vector2(40, 20)
	editor.end_node_move.emit()
	check(library.json != linked, "moving a node is an edit")
	undo.undo()
	await frames(2)
	same(library.json, linked, "which is taken back")
	editor.delete_nodes_request.emit([StringName(str(circle)), StringName(str(sweep))] as Array[StringName])
	await frames(2)
	same(nodes(editor), before, "deleting leaves what was there before")
	same(editor.get_connection_list().size(), wires, "and takes its wires along")
	# The next node gets a number of its own, also after one was deleted.
	saved = library.json

	# A value set in the inspector is seen in the scene, and is a step of its own.
	var node := by_title(editor, "Circle")
	editor.node_selected.emit(node)
	await frames(5)
	var values := EditorInterface.get_inspector().get_edited_object()
	same(values.get_class(), "OneiroiNodeValues", "the inspector has the node")
	var property := first_number(values)
	check(property != "", "it has a number")
	var was: Variant = values.get(property)
	history.create_action("Set " + property)
	history.add_do_property(values, property, was * 2.0)
	history.add_undo_property(values, property, was)
	history.commit_action()
	same(values.get(property), was * 2.0, "the number is set")
	check(library.json != saved, "in the library as well")
	await frames(5)
	check(instance.drawn().x > 0, "the scene still shows it")
	if OS.get_cmdline_user_args().size() > 1:
		await frames(60)
		get_viewport().get_texture().get_image().save_png(OS.get_cmdline_user_args()[1])
	undo.undo()
	same(values.get(property), was, "and taken back")
	same(library.json, saved, "in the library as well")

	values.set(property, was * 1.5)
	var edited: String = library.json

	# It is saved along with the scene.
	EditorInterface.save_scene()
	await frames(5)
	same(FileAccess.get_file_as_string(FILE), edited, "the file has the edit")

	# The inspector still has a node of the graph which was open before.
	instance.visible = false
	instance.library = ClassDB.class_call_static("OneiroiCheck", "example", "palace")
	editor.edit(instance.library, "")
	await frames(30)
	check(nodes(editor) != before, "another graph stays open")
	values.set(property, was)
	await frames(2)
	same(library.json, saved, "a value of the graph before is taken back")
	same(nodes(editor), before, "which opens that graph again")

	# With the mouse: a wire from pin to pin, and one to where nothing is.
	circle = editor.add("Circle", Vector2(3000, 3000))
	sweep = editor.add("Sweep", Vector2(3300, 3000))
	# It only scrolls to where nodes are, once it knows them.
	await frames(5)
	editor.zoom = 1.0
	editor.scroll_offset = editor.get_node(str(circle)).position_offset - Vector2(100, 70)
	await frames(5)
	var from: Vector2 = pin(editor, circle, false, 0)
	await drag(from, pin(editor, sweep, true, 1))
	same(editor.get_connection_list().size(), wires + 1, "a wire is pulled from pin to pin")
	var count := nodes(editor).size()
	await drag(from, from + Vector2(120, 150))
	var popup: PopupPanel = editor.find_children("*", "PopupPanel", false, false)[0]
	check(popup.visible, "a wire to nowhere asks what goes there")
	var search: LineEdit = popup.find_children("*", "LineEdit", true, false)[0]
	search.text = "curve sweep"
	search.text_changed.emit(search.text)
	search.text_submitted.emit(search.text)
	await frames(2)
	same(nodes(editor).size(), count + 1, "what was searched for is added")
	same(editor.get_connection_list().size(), wires + 2, "with the wire")
	check(not popup.visible, "nothing is asked anymore")

	DirAccess.remove_absolute(FILE)
	DirAccess.remove_absolute("res://check_editor.tscn")
	print("%d failed" % failed)
	get_tree().quit(mini(failed, 1))


# Where a pin is in the window.
func pin(editor: GraphEdit, id: int, input: bool, port: int) -> Vector2:
	var node: GraphNode = editor.get_node(str(id))
	var at := node.get_input_port_position(port) if input else node.get_output_port_position(port)
	return node.get_global_transform() * at


func drag(from: Vector2, to: Vector2) -> void:
	for step in 6:
		var event: InputEventMouse
		if step == 0 or step == 5:
			event = InputEventMouseButton.new()
			event.button_index = MOUSE_BUTTON_LEFT
			event.pressed = step == 0
		else:
			event = InputEventMouseMotion.new()
			event.relative = (to - from) / 4
		event.button_mask = MOUSE_BUTTON_MASK_LEFT if step < 5 else 0
		event.position = from.lerp(to, step / 4.0) if step < 5 else to
		event.global_position = event.position
		get_viewport().push_input(event)
		await frames(1)


func nodes(editor: GraphEdit) -> Array:
	var names := editor.get_children().filter(func(child: Node) -> bool: return child is GraphNode)
	names = names.map(func(child: Node) -> String: return child.name)
	names.sort()
	return names


func by_title(editor: GraphEdit, title: String) -> GraphNode:
	for child in editor.get_children():
		if child is GraphNode and child.title == title:
			return child
	return null


func first_number(values: Object) -> String:
	for property in values.get_property_list():
		if property.type == TYPE_FLOAT:
			return property.name
	return ""


func frames(count: int) -> void:
	for _frame in count:
		await get_tree().process_frame


func same(found: Variant, expected: Variant, what: String) -> void:
	check(found == expected, "%s: %s and not %s" % [what, str(found).left(300), str(expected).left(300)] if found != expected else what)


func check(good: bool, what: String) -> void:
	if good:
		print("ok: ", what)
	else:
		failed += 1
		printerr("FAILED: ", what)
