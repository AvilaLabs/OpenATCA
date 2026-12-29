#!/usr/bin/env bash
# The 24 USGS 3DEP tiles (1 arc-second, public domain) under the dense disc of the scale load, fetched
# into the directory given and checked against the digests of the copies the measurements were planned
# on. A tile that cannot be fetched, or is not that file, ends the run: none is left out.
set -euo pipefail
dir=${1:?usage: fetch_terrain_tiles.sh DIR}
base=https://prd-tnm.s3.amazonaws.com/StagedProducts/Elevation/1/TIFF/current
mkdir -p "$dir"
sums=$(cat <<'SUMS'
d34cbaeb91c4c98ecdcd92b2673497715a8ab7a9405ed4067b8894e9a1b26534  USGS_1_n41w086.tif
a0a9e648e719cb38cd4a246cebc3614ee251765b3c52928de1cb51821b2ec9a1  USGS_1_n41w087.tif
65cbf72cf37d6d1c24fa8fff575b8f869337cf8732968837ca825849a9b06c72  USGS_1_n41w088.tif
aff2096f7d695f9820980d7162aa293fdc7715fb18e9e28895c6cecc42fe7988  USGS_1_n41w089.tif
3c240947e63ed202160444ca9da93aac27d1a4ba4bf7727342b2389f5f53fd74  USGS_1_n41w090.tif
c4fcb6faf1190f7cafe209d343567294e66bac8bbb406bc2255f5555e3c7d7f5  USGS_1_n41w091.tif
36503daccc95495da32ddee9375ace253ed1fcfb021cf94ed1f8d93c4cc287f0  USGS_1_n42w086.tif
7563d016eaf7982a8a68a0a05690e6c58f3a5a1a6f83091f68604402eacee706  USGS_1_n42w087.tif
de2de0d23bc0e8850a72fde969b0b214c352678c7d0ab230045ae3e92bd1fb09  USGS_1_n42w088.tif
b29ce24b413e2cfe23394e0ff43f1ca3cc91cbf7c57724959d98aed6bdd97ca7  USGS_1_n42w089.tif
1276a0ea763053e535bbf7983f2bceac4c4513a3b918aaab0b0c34bca560c201  USGS_1_n42w090.tif
5dc8c88b3b387ea618fc5943c7abbadc3636a13bd67229a115db19831bfe1f43  USGS_1_n42w091.tif
e61b90db3bf6d5420639f652f31367b4f889e8688945dbb2e53a091b5a61b14f  USGS_1_n43w086.tif
bd9f196b2c8914bfe33af534e7cad53d11c4eb4e4e171b0fd95395413cefb0e1  USGS_1_n43w087.tif
760ef5ce8b9ca541fd8f13ce2af73a72f7ed492160ce0567079cadea985ae546  USGS_1_n43w088.tif
b793c12b491bc92f6965a975158a1b819a3711c5704bf4a582b0fb7d0eda7c99  USGS_1_n43w089.tif
25b8bcf36e6b7459c4ddee6f4213fbea7fa46e3af8ebe7f4ece362456eba0c17  USGS_1_n43w090.tif
3085d80ce6ec8e630249ceaf6f40d7082461e6737510b43e30c73ee9ed07f199  USGS_1_n43w091.tif
32a3c6da9bf9d88b43a570b2caed9ff047d1475f9a8d7eecbaf54cccc8a52070  USGS_1_n44w086.tif
78358d9766107241b6fff3bc2abd423e303e218911f378598401f4731b9b93fc  USGS_1_n44w087.tif
12ae3e19c924ad5116016990713529f1a5fb34e77255f63718d2165a58b8706e  USGS_1_n44w088.tif
ebbe6778a86a3480fcf40ca1ad1fccb4fd0990c4d0190f55d6b13cffb3ac753c  USGS_1_n44w089.tif
d28fc2349e5f531a9cb35c43d83a4a26a516be82a6a849edd85aa62d65d8684d  USGS_1_n44w090.tif
545f752b3d1765c0807d6bcde33effd9904947a37db58d651968b1e3053fd633  USGS_1_n44w091.tif
SUMS
)
while read -r _ name; do
  cell=${name#USGS_1_}
  cell=${cell%.tif}
  curl --fail --silent --show-error --retry 5 --retry-delay 10 --retry-all-errors \
    -o "$dir/$name" "$base/$cell/$name"
done <<<"$sums"
(cd "$dir" && sha256sum -c --strict) <<<"$sums"
