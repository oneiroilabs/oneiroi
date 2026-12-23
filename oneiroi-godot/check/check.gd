# Runs every node on a device of Godot and compares it with the CPU, see Design > Godot in the book.
extends SceneTree


func _init() -> void:
	quit(0 if ClassDB.class_call_static("OneiroiCheck", "run") else 1)
