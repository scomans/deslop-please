extends Control

const Ring = preload("res://hud/ring.gd")

var ring := Ring.new()


func show_count(count: int) -> void:
	ring.add(count)
