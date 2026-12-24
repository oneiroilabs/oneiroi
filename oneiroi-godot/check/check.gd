# Runs every node on a device of Godot and compares it with the CPU, see Design > Godot in the book.
extends SceneTree


func _init() -> void:
	# A script error alone would leave Godot running.
	if not ClassDB.class_exists("OneiroiCheck"):
		printerr("Build the plugin with --features check first")
		quit(1)
		return
	quit(0 if ClassDB.class_call_static("OneiroiCheck", "run") else 1)
