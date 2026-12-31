set -e
mkdir -p src; cd src
for r in centau/vide ukendio/jecs evaera/Cmdr dphfox/Fusion Sleitnick/RbxUtil jsdotlua/react-lua MadStudioRoblox/ProfileStore; do
  n=$(basename $r); [ -d $n ] || git clone -q --depth 1 https://github.com/$r $n
  rm -rf $n/.git; find $n -name '*.project.json' -delete; find $n -name '.luaurc' -delete; find $n -name '*.toml' -delete; find $n -name '.darklua*' -delete
done
cd ..
echo '{"name":"corpus","tree":{"$className":"DataModel","ReplicatedStorage":{"$path":"src"}}}' > default.project.json
printf '[project]\nsrc_dirs = ["src"]\n' > evi.toml
