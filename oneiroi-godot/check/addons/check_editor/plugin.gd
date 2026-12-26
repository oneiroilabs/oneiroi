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

	await names_and_copies(editor)
	await curves(editor)
	await handles(editor)
	await clicks()
	await sheet(editor)

	DirAccess.remove_absolute(FILE)
	DirAccess.remove_absolute("res://check_editor.tscn")
	print("%d failed" % failed)
	get_tree().quit(mini(failed, 1))


# Copies of nodes, a preview of one, and names which the scene knows.
func names_and_copies(editor: GraphEdit) -> void:
	var library: Resource = ClassDB.class_call_static("OneiroiCheck", "example", "palace")
	var root := EditorInterface.get_edited_scene_root()
	var instance: Node3D = root.get_node("Fence")
	instance.visible = true
	instance.library = library
	instance.graph = "palace"
	editor.edit(library, "palace")
	await frames(20)
	var history := EditorInterface.get_editor_undo_redo()
	var undo := history.get_history_undo_redo(history.get_object_history_id(library))
	var saved: String = library.json
	var drawn: Vector4i = instance.drawn()

	# Two nodes, of which one is linked to the other.
	var wire: Dictionary = editor.get_connection_list()[0]
	var picked := [str(wire.from_node), str(wire.to_node)]
	pick(editor, picked)
	var count := nodes(editor).size()
	editor.duplicate_nodes_request.emit()
	await frames(2)
	var copies: Array = nodes(editor).filter(func(name: String) -> bool: return editor.get_node(name).selected)
	check(copies.size() in [1, 2] and not picked.any(func(name: String) -> bool: return name in copies), "the copies are selected")
	same(nodes(editor).size(), count + copies.size(), "and are there")
	undo.undo()
	await frames(2)
	same(library.json, saved, "duplicating is one step")
	# Only text can be put back, so somebody's image stays where it is.
	if DisplayServer.clipboard_has_image():
		print("copying was not checked: there is an image in the clipboard")
	else:
		pick(editor, picked)
		var clipboard := DisplayServer.clipboard_get()
		editor.copy_nodes_request.emit()
		same(library.json, saved, "copying changes nothing")
		editor.paste_nodes_request.emit()
		await frames(2)
		DisplayServer.clipboard_set(clipboard)
		same(nodes(editor).size(), count + copies.size(), "pasting adds the same")
		check(EditorInterface.get_inspector().get_edited_object() != null, "the inspector has a pasted node")
		undo.undo()
		await frames(5)
		same(EditorInterface.get_inspector().get_edited_object(), null, "and none once it is gone")
		same(library.json, saved, "and is one step")

	# Only one node is shown, which no file knows.
	var part := by_kind(editor)
	eye(part).pressed.emit()
	await frames(10)
	var alone: Vector4i = instance.drawn()
	check(alone.x > 0 and alone.y < drawn.y, "one node is shown: %s of %s" % [alone, drawn])
	same(library.json, saved, "which is no edit")
	if OS.get_cmdline_user_args().size() > 1:
		editor.zoom = 1.0
		editor.scroll_offset = part.position_offset - Vector2(700, 60)
		await frames(60)
		get_viewport().get_texture().get_image().save_png(OS.get_cmdline_user_args()[1].replace(".png", "-node.png"))
	eye(part).pressed.emit()
	await frames(10)
	same(instance.drawn(), drawn, "the whole graph is shown again")

	# The menu of the graph.
	var menus := editor.get_menu_hbox().find_children("*", "MenuButton", true, false)
	var menu: PopupMenu = menus[0].get_popup()
	menu.about_to_popup.emit()
	press(menu, "Name and description...")
	var dialog: ConfirmationDialog = editor.find_children("*", "ConfirmationDialog", false, false)[0]
	check(dialog.visible, "it asks for a name")
	var field: LineEdit = dialog.find_children("*", "LineEdit", true, false)[0]
	same(field.text, "palace", "and has the one of now")
	field.text = "window" if "window" in library.graphs() else library.graphs()[0]
	field.text_changed.emit(field.text)
	check(dialog.get_ok_button().disabled, "a name which is taken is refused")
	field.text = "castle"
	field.text_changed.emit(field.text)
	dialog.confirmed.emit()
	dialog.hide()
	await frames(5)
	check("castle" in library.graphs() and not "palace" in library.graphs(), "the graph has another name")
	same(instance.graph, "castle", "which the scene follows")
	same(instance.drawn(), drawn, "and still shows")
	undo.undo()
	await frames(5)
	same(library.json, saved, "the name is taken back")
	same(instance.graph, "palace", "in the scene too")
	same(nodes(editor).size(), count, "the same graph is open")

	# A new graph, with a parameter made from a pin.
	menu.about_to_popup.emit()
	press(menu, "New graph")
	await frames(5)
	check(not by_title(editor, "Output").get_titlebar_hbox().has_node("Show"), "nothing is left of the graph before")
	var made: int = editor.add("Circle", Vector2(300, 100))
	await frames(5)
	var circle: GraphNode = editor.get_node(str(made))
	right_click(circle, circle.get_input_port_position(0))
	await frames(2)
	var pins: PopupMenu = editor.find_children("*", "PopupMenu", false, false)[0]
	check(pins.visible, "a pin has a menu")
	# Menus are windows, whose places are on the screen.
	var at := Vector2(get_window().position) + pin(editor, made, true, 0)
	check(Rect2(at - Vector2(100, 100), Vector2(200, 200)).has_point(pins.position), "next to the mouse: %s, %s" % [pins.position, at])
	press(pins, "Make a parameter of it")
	pins.hide()
	await frames(5)
	instance.graph = library.graphs()[-1]
	for name in library.graphs():
		if name.begins_with("graph"):
			instance.graph = name
	await frames(5)
	check("parameters/radius" in properties(instance), "the scene has the parameter")
	instance.set("parameters/radius", 3.0)
	var input := by_title(editor, "Input")
	right_click(input, input.get_output_port_position(0))
	await frames(2)
	press(pins, "Name and description...")
	field.text = "width"
	field.text_changed.emit(field.text)
	dialog.confirmed.emit()
	dialog.hide()
	pins.hide()
	await frames(5)
	same(instance.get("parameters/width"), 3.0, "its value has the new name")
	check(not "parameters/radius" in properties(instance), "and not the one before")
	undo.undo()
	await frames(5)
	same(instance.get("parameters/radius"), 3.0, "until it is taken back")
	var gone: String = instance.graph
	instance.graph = "palace"
	menu.about_to_popup.emit()
	press(menu, "Delete graph")
	await frames(5)
	check(not gone in library.graphs(), "a graph is deleted")


# A curve drawn at an input, in the inspector.
func curves(editor: GraphEdit) -> void:
	var library: Resource = EditorInterface.get_edited_scene_root().get_node("Fence").library
	var sweep: int = editor.add("Sweep", Vector2(0, -400))
	var saved: String = library.json
	editor.node_selected.emit(editor.get_node(str(sweep)))
	await frames(10)
	var inspector := EditorInterface.get_inspector()
	var values := inspector.get_edited_object()
	var history := EditorInterface.get_editor_undo_redo()
	var undo := history.get_history_undo_redo(history.get_object_history_id(values))
	same(values.get("Scale"), PackedVector2Array(), "no curve is drawn yet")
	row_of(inspector, "Scale").find_children("*", "Button", true, false).filter(func(button: Button) -> bool: return button.text == "Draw a curve")[0].pressed.emit()
	await frames(10)
	same(values.get("Scale"), PackedVector2Array([Vector2(0, 1), Vector2(1, 1)]), "it starts flat")
	check("Scale interpolation" in properties(values), "how it goes from point to point can be picked")
	var flat: String = library.json
	check(flat != saved, "it is in the library")

	# With the mouse: a new point in the middle, pulled down in the same drag.
	var curve: Control = row_of(inspector, "Scale").find_children("*", "OneiroiCurve", true, false)[0]
	inspector.ensure_control_visible(curve)
	await frames(5)
	var middle := curve.get_global_rect().get_center()
	await drag(middle, middle + Vector2(0, 20), 1.0)
	await frames(5)
	var points: PackedVector2Array = values.get("Scale")
	same(points.size(), 3, "a click adds a point")
	check(points.size() == 3 and points[1].x > 0.45 and points[1].x < 0.55 and points[1].y < 0.4, "which is dragged down: %s" % points)
	if OS.get_cmdline_user_args().size() > 1:
		await frames(60)
		get_viewport().get_texture().get_image().save_png(OS.get_cmdline_user_args()[1].replace(".png", "-curve.png"))
	undo.undo()
	await frames(5)
	same(library.json, flat, "the whole drag is one step")
	undo.redo()
	await frames(5)
	values.set("Scale interpolation", 1)
	# The inspector only looks for what changed a few times each second.
	await get_tree().create_timer(1.0).timeout
	same(values.get("Scale"), points, "another interpolation keeps the points")
	# The point in the middle is lower than the click which made it.
	await click(middle + Vector2(0, 20), MOUSE_BUTTON_RIGHT)
	await frames(5)
	same(values.get("Scale").size(), 2, "the right button takes a point out")
	# Beyond the graph, where the point stays as far as the mouse went.
	var height := curve.size.y - 20 * EditorInterface.get_editor_scale()
	await drag(middle, middle - Vector2(0, 2 * height), 1.0)
	await frames(5)
	var far: PackedVector2Array = values.get("Scale")
	check(far.size() == 3 and absf(far[1].y - 2.5) < 0.05, "a point is dragged out of the graph: %s" % far)
	undo.undo()
	await frames(5)
	values.set("Scale", PackedVector2Array())
	await frames(5)
	same(library.json, saved, "without points there is no curve")
	undo.undo()
	await frames(5)
	same(values.get("Scale"), points, "taking a point out is a step of its own")


# The handles of a node over the scene, with the mouse.
func handles(editor: GraphEdit) -> void:
	var instance: Node3D = EditorInterface.get_edited_scene_root().get_node("Fence")
	var library: Resource = ClassDB.class_call_static("OneiroiCheck", "example", "fence")
	instance.library = null
	instance.graph = "fence"
	instance.library = library
	instance.transform = Transform3D(Basis(Vector3.UP, 0.5).scaled(Vector3(1.5, 1.5, 1.5)), Vector3(0.5, 0.2, -0.3))
	editor.edit(library, "fence")
	EditorInterface.edit_node(instance)
	EditorInterface.get_selection().add_node(instance)
	await frames(10)
	same(editor.handle_at(0), Vector2.INF, "an instance in the inspector has no handles of ours")
	var id: int = editor.add("Transform", Vector2(0, -400))
	var saved: String = library.json
	var node: GraphNode = editor.get_node(str(id))
	await frames(5)
	editor.set_selected(node)
	await frames(10)
	var values := EditorInterface.get_inspector().get_edited_object()
	same(values.get_class(), "OneiroiNodeValues", "a node of the graph is in the inspector")
	same(EditorInterface.get_selection().get_selected_nodes().size(), 0, "nothing of the scene is picked then")

	var view := EditorInterface.get_editor_viewport_3d()
	var camera := view.get_camera_3d()
	var corner: Vector2 = view.get_parent().get_global_rect().position
	var seen := func(at: Vector3) -> Vector2: return corner + camera.unproject_position(instance.global_transform * at)
	var from: Vector2 = corner + editor.handle_at(0)
	check(from.distance_to(seen.call(Vector3.ZERO)) < 1, "the first handle is where the shape is: %s, %s" % [from, seen.call(Vector3.ZERO)])
	# Slower than what Godot joins to one step.
	await drag(from, from + Vector2(90, -40), 1.0)
	await frames(5)
	var moved: Vector3 = values.get("Translate")
	check(seen.call(moved).distance_to(from + Vector2(90, -40)) < 1, "it is dragged to the mouse: %s" % moved)
	check(library.json != saved, "which the library has")
	if OS.get_cmdline_user_args().size() > 1:
		await hover(corner + editor.handle_at(0))
		await frames(60)
		get_viewport().get_texture().get_image().save_png(OS.get_cmdline_user_args()[1].replace(".png", "-handles.png"))
	var history := EditorInterface.get_editor_undo_redo()
	var undo := history.get_history_undo_redo(history.get_object_history_id(library))
	undo.undo()
	await frames(5)
	same(library.json, saved, "the whole drag is one step")
	same(values.get("Translate"), Vector3.ZERO, "also in the inspector")

	# Taken back while it lasts, it was no edit.
	var steps := undo.get_history_count()
	await press_at(from, MOUSE_BUTTON_LEFT, true)
	await hover(from + Vector2(50, 50), MOUSE_BUTTON_MASK_LEFT)
	check(library.json != saved, "a drag is seen while it lasts")
	await press_at(from + Vector2(50, 50), MOUSE_BUTTON_RIGHT, true)
	await press_at(from + Vector2(50, 50), MOUSE_BUTTON_RIGHT, false)
	await press_at(from + Vector2(50, 50), MOUSE_BUTTON_LEFT, false)
	await frames(5)
	same(library.json, saved, "the right button takes it back")
	same(undo.get_history_count(), steps, "and leaves no step")

	# A parameter this instance sets: the drag is one of the scene then.
	editor.zoom = 1.0
	editor.scroll_offset = node.position_offset - Vector2(200, 100)
	await frames(5)
	right_click(node, node.get_input_port_position(row_named(node, "Translate")))
	await frames(2)
	var pins: PopupMenu = editor.find_children("*", "PopupMenu", false, false)[0]
	press(pins, "Make a parameter of it")
	pins.hide()
	await frames(5)
	instance.set("parameters/translate", Vector3(0, 0.5, 0))
	await frames(5)
	saved = library.json
	from = corner + editor.handle_at(0)
	check(from.distance_to(seen.call(Vector3(0, 0.5, 0))) < 1, "the handle is where the instance has it")
	await drag(from, from + Vector2(-60, 30))
	await frames(5)
	moved = instance.get("parameters/translate")
	check(seen.call(moved).distance_to(from + Vector2(-60, 30)) < 1, "the instance gets the value: %s" % moved)
	same(library.json, saved, "the graph stays as it is")
	history.get_history_undo_redo(history.get_object_history_id(instance)).undo()
	same(instance.get("parameters/translate"), Vector3(0, 0.5, 0), "it is a step of the scene")

	# Back to the instance.
	EditorInterface.edit_node(instance)
	await frames(5)
	same(editor.handle_at(0), Vector2.INF, "the instance is edited again")


# What a click in the scene picks, which Godot can't know for our nodes.
func clicks() -> void:
	var root := EditorInterface.get_edited_scene_root()
	var fence: Node3D = root.get_node("Fence")
	fence.visible = false
	var selection := EditorInterface.get_selection()
	var view := EditorInterface.get_editor_viewport_3d()
	var camera := view.get_camera_3d()
	var towards := -camera.global_basis.z
	var middle := camera.global_position + towards * 4
	var side := camera.global_basis.x
	var library: Resource = ClassDB.class_call_static("OneiroiCheck", "example", "sphere")
	var made: Array[Node3D] = []
	for at: Vector3 in [middle - side, middle + side]:
		var sphere: Node3D = ClassDB.instantiate("OneiroiInstance")
		sphere.library = library
		sphere.transform = Transform3D(Basis.from_scale(Vector3.ONE * 0.5), at)
		root.add_child(sphere)
		sphere.owner = root
		made.append(sphere)
	var mesh := MeshInstance3D.new()
	mesh.mesh = BoxMesh.new()
	mesh.scale = Vector3.ONE * 0.2
	mesh.position = camera.global_position.lerp(made[1].position, 0.7)
	root.add_child(mesh)
	mesh.owner = root
	await frames(60)

	var corner: Vector2 = view.get_parent().get_global_rect().position
	var seen := func(node: Node3D) -> Vector2: return corner + camera.unproject_position(node.global_position)
	var left: Vector2 = seen.call(made[0])
	var beside: Vector2 = seen.call(made[1]) + Vector2(seen.call(made[1]) - left) * 0.18
	selection.clear()
	await click_scene(left)
	same(selection.get_selected_nodes(), [made[0]], "a click picks what is under it")
	await click_scene(beside)
	same(selection.get_selected_nodes(), [made[1]], "and then only the next")
	await click_scene(seen.call(made[1]))
	same(selection.get_selected_nodes(), [mesh], "a mesh of Godot in front is what is picked")
	mesh.position = camera.global_position.lerp(made[1].position, 1.3)
	await frames(5)
	await click_scene(seen.call(made[1]))
	same(selection.get_selected_nodes(), [made[1]], "but not one behind it")
	await click_scene(left, true)
	same(selection.get_selected_nodes().size(), 2, "shift adds")
	await click_scene(left, true)
	same(selection.get_selected_nodes(), [made[1]], "and takes away")
	await drag(left, left + Vector2(0, 60))
	await frames(20)
	check(made[0] not in selection.get_selected_nodes(), "a drag is no click")
	await click_scene(left + (left - beside) * 0.6)
	same(selection.get_selected_nodes(), [], "beside everything nothing is picked")

	made[0].set_meta("_edit_lock_", true)
	await click_scene(left)
	same(selection.get_selected_nodes(), [], "what is locked can't be picked")
	made[0].remove_meta("_edit_lock_")
	# In a group, it is the group.
	var group := Node3D.new()
	root.add_child(group)
	group.owner = root
	made[0].reparent(group)
	made[0].owner = root
	group.set_meta("_edit_group_", true)
	await frames(30)
	await click_scene(left)
	same(selection.get_selected_nodes(), [group], "a group is picked as a whole")
	selection.clear()
	for node: Node in [group, made[1], mesh]:
		node.queue_free()
	fence.visible = true
	await frames(5)


func click_scene(at: Vector2, shift := false) -> void:
	for pressed in [true, false]:
		await press_at(at, MOUSE_BUTTON_LEFT, pressed, shift)
	# The answer comes frames later.
	await frames(20)


# The values of a node as a table.
func sheet(editor: GraphEdit) -> void:
	var library: Resource = ClassDB.class_call_static("OneiroiCheck", "example", "fence")
	editor.edit(library, "fence")
	await frames(10)
	var table: Control = editor.get_parent().get_child(1)
	var open: Button = null
	for button: Node in editor.get_menu_hbox().get_children():
		if button is Button and button.text == "Values":
			open = button
	check(not table.visible, "the table is closed at first")
	var id: int = editor.add("Transform", Vector2(0, -400))
	check(editor.link(editor.add("Circle", Vector2(-300, -400)), "circle", id, "shape"), "something is moved")
	pick(editor, [str(id)])
	open.button_pressed = true
	await until(func() -> bool: return table.row_count() > 0)
	check(table.visible, "it is opened")
	same(table.row_count(), 1, "a shape which is moved is one reference")
	var numbers := func() -> Array: return range(8).map(func(column: int) -> String: return table.text(0, column))
	same(numbers.call(), ["0", "0", "0", "1.0000", "0", "0", "0", "1.0000"], "which stays where it is")
	var inspector := EditorInterface.get_inspector()
	inspector.get_edited_object().set("Translate", Vector3(0.5, 2, -1))
	await until(func() -> bool: return table.text(0, 5) == "2.0000")
	same(numbers.call(), ["0", "0", "0", "1.0000", "0.5000", "2.0000", "-1.0000", "1.0000"], "and follows an edit")
	await frames(60)
	var fields := inspector.find_children("*", "EditorSpinSlider", true, false).slice(0, 3)
	same(fields.map(func(field: Range) -> float: return field.value), [0.5, 2.0, -1.0], "as does the inspector")
	pick(editor, [])
	await until(func() -> bool: return table.row_count() > 1)
	check(table.row_count() > 1, "without a node it is the whole graph: %d" % table.row_count())
	# The numbers are drawn, not only there.
	await frames(5)
	var seen := table.get_child(1) as Control
	var drawn := get_viewport().get_texture().get_image().get_region(Rect2i(seen.get_global_rect()))
	var light := 0
	for x in drawn.get_width():
		for y in drawn.get_height():
			light += int(drawn.get_pixel(x, y).get_luminance() > 0.5)
	check(light > 200, "its numbers are seen: %d" % light)
	if OS.get_cmdline_user_args().size() > 1:
		get_viewport().get_texture().get_image().save_png(OS.get_cmdline_user_args()[1].replace(".png", "-sheet.png"))
	open.button_pressed = false
	await frames(2)
	check(not table.visible and table.row_count() == 0, "closed it keeps nothing")


# Waits for what another thread does, but not for ever.
func until(done: Callable) -> void:
	for _frame in 300:
		if done.call():
			return
		await frames(1)


# Which input of a node is called `text`.
func row_named(node: GraphNode, text: String) -> int:
	var rows := node.get_children()
	for at in rows.size():
		if rows[at].find_children("*", "Label", true, false).any(func(label: Label) -> bool: return label.text == text) or (rows[at] is Label and rows[at].text == text):
			return at
	check(false, "there is an input `%s`" % text)
	return 0


func press_at(at: Vector2, button: MouseButton, pressed: bool, shift := false) -> void:
	var event := InputEventMouseButton.new()
	event.button_index = button
	event.pressed = pressed
	event.shift_pressed = shift
	event.position = at
	event.global_position = at
	get_viewport().push_input(event)
	await frames(1)


func hover(at: Vector2, buttons := 0) -> void:
	var event := InputEventMouseMotion.new()
	event.button_mask = buttons
	event.position = at
	event.global_position = at
	get_viewport().push_input(event)
	await frames(1)


func row_of(inspector: EditorInspector, property: String) -> EditorProperty:
	for row: EditorProperty in inspector.find_children("*", "OneiroiCurveProperty", true, false):
		if row.get_edited_property() == property:
			return row
	return null


func click(at: Vector2, button: MouseButton) -> void:
	for pressed in [true, false]:
		await press_at(at, button, pressed)


func pick(editor: GraphEdit, picked: Array) -> void:
	for name in nodes(editor):
		editor.get_node(str(name)).selected = name in picked


func eye(node: GraphNode) -> Button:
	return node.get_titlebar_hbox().find_children("*", "Button", false, false)[0]


# A node which is one shape of several.
func by_kind(editor: GraphEdit) -> GraphNode:
	for wire in editor.get_connection_list():
		if editor.get_node(str(wire.to_node)).title == "Output":
			return editor.get_node(str(wire.from_node))
	return null


func press(menu: PopupMenu, text: String) -> void:
	for at in menu.item_count:
		if menu.get_item_text(at) == text:
			check(not menu.is_item_disabled(at), "`%s` can be pressed" % text)
			menu.id_pressed.emit(menu.get_item_id(at))
			return
	check(false, "there is `%s`" % text)


func right_click(node: GraphNode, at: Vector2) -> void:
	var event := InputEventMouseButton.new()
	event.button_index = MOUSE_BUTTON_RIGHT
	event.pressed = true
	event.position = node.get_global_transform() * (at + Vector2(20 if at.x < 5 else -20, 0))
	event.global_position = event.position
	get_viewport().push_input(event)


func properties(object: Object) -> Array:
	return object.get_property_list().map(func(property: Dictionary) -> String: return property.name)


# Where a pin is in the window.
func pin(editor: GraphEdit, id: int, input: bool, port: int) -> Vector2:
	var node: GraphNode = editor.get_node(str(id))
	var at := node.get_input_port_position(port) if input else node.get_output_port_position(port)
	return node.get_global_transform() * at


# With a `rest` in seconds on the way.
func drag(from: Vector2, to: Vector2, rest := 0.0) -> void:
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
		if step == 2 and rest > 0:
			await get_tree().create_timer(rest).timeout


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
