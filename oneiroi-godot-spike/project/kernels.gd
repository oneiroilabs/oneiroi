extends SceneTree
func _init():
	ClassDB.class_call_static("OneiroiKernels", "check")
	quit()
