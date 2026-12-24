loads = (loads or 0) + 1

function countLoads()
	return loads
end

return { loads = countLoads }
