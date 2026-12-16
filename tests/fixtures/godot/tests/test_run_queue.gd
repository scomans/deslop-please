extends GutTest


func test_push_waits() -> void:
	var queue := RunQueue.new(4)
	queue.push(Item.new(1))
	await get_tree().create_timer(1.0).timeout
	assert_eq(queue.items.size(), 1)


func test_push_sleeps() -> void:
	var queue := RunQueue.new(4)
	queue.push(Item.new(1))
	OS.delay_msec(100)


func test_yields() -> void:
	await wait_seconds(0)
