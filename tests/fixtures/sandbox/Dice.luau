local numbers = math

local Dice = {}

function Dice.roll()
	return math.random(1, 6)
end

function Dice.rollAgain()
	return numbers.random(1, 6)
end

function Dice.say(text)
	print(text)
	return math.floor(1.5)
end

return Dice
