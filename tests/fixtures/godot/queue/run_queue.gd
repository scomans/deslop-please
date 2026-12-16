class_name RunQueue
extends RefCounted

signal drained

var items: Array[Item] = []
var buffer := Buffer.new()
var _limit: int


func _init(limit: int) -> void:
	_limit = limit


func push(item: Item) -> void:
	items.append(item)
	if is_full():
		drained.emit()


func is_full() -> bool:
	return items.size() >= _limit
