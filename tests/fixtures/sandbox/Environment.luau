return {
	script = getfenv().script,
	caller = function()
		return getfenv(2).script
	end,
}
