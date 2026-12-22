-- luau-lsp type errors, reported by `evi analyze`. The file is formatted, so
-- stylua is quiet; selene only reports the misspelled global at the bottom.

export type Item = {
    name: string,
    count: number,
}

local Inventory = {}

function Inventory.add(items: { Item }, name: string, count: number): { Item }
    table.insert(items, { name = name, count = count })
    return items
end

function Inventory.total(items: { Item }): number
    local sum = 0
    for _, item in items do
        sum += item.count
    end
    return sum
end

-- TypeError: passing a string where a number is expected
local items = Inventory.add({}, "Sword", "three")

-- TypeError: `amount` is not a field of Item
print(items[1].amount)

-- TypeError: returning a string from a function annotated to return a number
function Inventory.describe(item: Item): number
    return item.name .. " x" .. item.count
end

-- TypeError: table is missing the required `count` field
local potion: Item = { name = "Potion" }

-- Unknown global (luau-lsp) / undefined_variable (selene): typo of `Inventory`
Inventry.total({ potion })

return Inventory
