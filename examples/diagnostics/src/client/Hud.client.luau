-- stylua formatting, reported by `evi fmt --check`. The code type-checks; it
-- is just written in a messy style. selene also flags the one-line `if` at
-- the bottom (multiple_statements).

local Players=game:GetService('Players')
local player   =   Players.LocalPlayer



local function formatScore(score:number):string
	return string.format("%d pts",score)
end

local labels = {score=0,lives=3,level=1}

if player then print(formatScore(labels.score)) end
