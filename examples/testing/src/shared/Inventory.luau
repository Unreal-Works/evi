--!strict

export type Inventory = {
	capacity: number,
	items: { [string]: number },
}

local Inventory = {}

function Inventory.new(capacity: number): Inventory
	return { capacity = capacity, items = {} }
end

function Inventory.count(inventory: Inventory): number
	local total = 0
	for _, amount in inventory.items do
		total += amount
	end
	return total
end

-- Adds as much as fits and returns how much that was.
function Inventory.add(inventory: Inventory, item: string, amount: number): number
	if amount <= 0 then
		return 0
	end

	local added = math.min(amount, inventory.capacity - Inventory.count(inventory))
	if added > 0 then
		inventory.items[item] = (inventory.items[item] or 0) + added
	end
	return added
end

function Inventory.isFull(inventory: Inventory): boolean
	return Inventory.count(inventory) >= inventory.capacity
end

return Inventory
