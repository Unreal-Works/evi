-- A file with no problems, for contrast.

local Clean = {}

function Clean.greet(name: string): string
    return `Hello, {name}!`
end

return Clean
