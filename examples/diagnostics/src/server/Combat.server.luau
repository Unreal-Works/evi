-- selene lints, reported by `evi lint`. luau-lsp also has its own versions of
-- a couple of these (LocalUnused, ForRange), so `evi analyze` flags them too.

local Players = game:GetService("Players")

local function damage(target: Model, amount: number)
    local humanoid = target:FindFirstChildOfClass("Humanoid") :: Humanoid
    -- unused_variable: `unusedBonus` is never read
    local unusedBonus = 10

    -- if_same_then_else (error): both branches are identical
    if amount > 50 then
        humanoid:TakeDamage(amount)
    else
        humanoid:TakeDamage(amount)
    end

    -- empty_if: nothing happens in this branch
    if amount < 0 then
    end
end

-- almost_swapped (error): this does not swap the two values
local left, right = 1, 2
left = right
right = left

-- divide_by_zero
local ratio = left / 0

-- suspicious_reverse_loop (error): this loop never runs
for i = #Players:GetPlayers(), 1 do
    print(i, ratio)
end

Players.PlayerAdded:Connect(function(player)
    -- shadowing: this `damage` hides the function above
    local damage = 5
    print(player.Name, damage)
end)

return damage
