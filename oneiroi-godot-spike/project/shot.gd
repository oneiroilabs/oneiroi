extends SceneTree
# -- graph name, camera position, target, out, [ssao] [taa]
func _init():
	var a = OS.get_cmdline_user_args()
	var root3d = Node3D.new()
	root.add_child(root3d)
	var env = Environment.new()
	env.background_mode = Environment.BG_SKY
	env.sky = Sky.new()
	env.sky.sky_material = ProceduralSkyMaterial.new()
	env.tonemap_mode = Environment.TONE_MAPPER_AGX
	env.ssao_enabled = "ssao" in a
	root.use_taa = "taa" in a
	var we = WorldEnvironment.new()
	we.environment = env
	root3d.add_child(we)
	var sun = DirectionalLight3D.new()
	sun.rotation = Vector3(-0.8, 0.6, 0)
	sun.shadow_enabled = true
	root3d.add_child(sun)
	var ground = MeshInstance3D.new()
	ground.mesh = PlaneMesh.new()
	ground.mesh.size = Vector2(30, 30)
	root3d.add_child(ground)
	var box = MeshInstance3D.new()
	box.mesh = BoxMesh.new()
	box.position = Vector3(1.0, 0.5, 0.8)
	if "box" in a: root3d.add_child(box)
	var cam = Camera3D.new()
	root3d.add_child(cam)
	cam.look_at_from_position(str_to_var("Vector3" + a[1]), str_to_var("Vector3" + a[2]))
	cam.fov = 50
	var n = ClassDB.instantiate("OneiroiSurfaces")
	n.graph = a[0]
	root3d.add_child(n)
	for i in 12: await process_frame
	await RenderingServer.frame_post_draw
	print("drawn ", n.drawn())
	root.get_texture().get_image().save_png(a[3])
	if a.has("code"): FileAccess.open("res://shader.txt", FileAccess.WRITE).store_string(n.shader_code)
	quit()
