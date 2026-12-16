extends RefCounted

const Hud = preload("hud.gd")

var hud: Hud
var total := 0


func add(count: int) -> void:
	total += count
	hud.show_count(total)
