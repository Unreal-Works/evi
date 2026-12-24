--!strict
local Counter = { count = 0 }

function Counter.add(): number
	Counter.count += 1
	return Counter.count
end

return Counter
