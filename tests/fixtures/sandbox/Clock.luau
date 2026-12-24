local Clock = {}

function Clock.later(callback)
	task.delay(5, callback)
end

function Clock.now()
	return os.time(), DateTime.now().UnixTimestamp
end

return Clock
