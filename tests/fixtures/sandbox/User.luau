local Counter = require("./Counter")
local Dice = require(script.Parent.Dice)

return {
	roll = function()
		return Dice.roll() + Counter.count
	end,
}
