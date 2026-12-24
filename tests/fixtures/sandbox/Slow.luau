-- Like Fast.luau, but this makes Jest replace the whole environment.
getfenv()

return function()
	local started, sum = os.clock(), 0
	for i = 1, 1e6 do
		sum += math.floor(i / 3) + math.abs(-i) + bit32.band(i, 3)
	end
	return os.clock() - started
end
