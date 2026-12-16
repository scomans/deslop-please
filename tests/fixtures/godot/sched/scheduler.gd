class_name Scheduler
extends Node

var queue: RunQueue


func _init(limit: int) -> void:
	queue = RunQueue.new(limit)
	queue.drained.connect(_on_drained)


func push(item: Item) -> void:
	queue.push(item)


func reset() -> void:
	queue.items = []
	queue.buffer.entries.clear()


func backlog() -> int:
	return queue.items.size()


func _on_drained() -> void:
	pass
