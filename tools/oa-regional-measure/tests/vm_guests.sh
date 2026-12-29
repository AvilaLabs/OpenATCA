#!/usr/bin/env bash
# The boot files and disks of the guests of the two-machine drill (row w5-04), made with the rights of
# root; needs qemu-system-x86, busybox-static, zstd, cpio and dmsetup.
#   vm_guests.sh boot OUT PROGRAM...   OUT/vmlinuz, the host's kernel, and OUT/initrd.gz, which holds
#       busybox, the modules of the virtual devices and each PROGRAM at its path with its libraries. A
#       guest mounts its disk at the folder `oa.dir=` of its command line, names its cables as
#       `oa.net=NAME:ADDRESS,...` says and runs run.sh of that folder.
#   vm_guests.sh disk NAME IMAGE FOLDER   an ext4 image that holds FOLDER, behind the block device
#       /dev/mapper/NAME, which the host can stop from taking anything.
#   vm_guests.sh clean NAME...   the block devices go.
set -euo pipefail
verb=$1
shift
case $verb in
boot)
  out=$1 root=$1/root
  shift
  kernel=$(uname -r)
  mkdir -p "$root"/{bin,proc,sys,dev,modules,tmp}
  cp "/boot/vmlinuz-$kernel" "$out/vmlinuz"
  cp "$(command -v busybox)" "$root/bin/busybox"
  for program in "$@"; do
    { echo "$program"; ldd "$program" | grep -o '/[^ ]*'; } | while read -r file; do
      mkdir -p "$root$(dirname "$file")"
      cp -L "$file" "$root$file"
    done
    # A guest unpacks this into half its memory at most: the program goes without its symbols.
    strip "$root$program"
    echo "guest program $(basename "$program"): $(($(stat -c %s "$root$program") >> 20)) MiB"
  done
  : >"$root/modules/order"
  { for module in virtio_pci virtio_blk virtio_net ext4; do
      modprobe --show-depends "$module" || true
    done; } | awk '$1 == "insmod" && !seen[$2]++ {print $2}' | while read -r path; do
    name=$(basename "$path")
    case $name in
      *.zst) name=${name%.zst}; zstd -dq "$path" -o "$root/modules/$name" ;;
      *) cp "$path" "$root/modules/$name" ;;
    esac
    echo "$name" >>"$root/modules/order"
  done
  cat >"$root/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
mount -t proc none /proc
mount -t sysfs none /sys
mount -t devtmpfs none /dev
mkdir /dev/shm
mount -t tmpfs none /dev/shm
for module in $(cat /modules/order); do insmod "/modules/$module"; done
for try in $(seq 100); do [ -b /dev/vda ] && break; sleep 0.1; done
dir=$(tr ' ' '\n' </proc/cmdline | sed -n 's/^oa.dir=//p')
mkdir -p "$dir"
mount -t ext4 /dev/vda "$dir"
ip link set lo up
i=0
for cable in $(tr ' ' '\n' </proc/cmdline | sed -n 's/^oa.net=//p' | tr ',' ' '); do
  ip link set "eth$i" name "${cable%:*}"
  ip link set "${cable%:*}" up
  ip addr add "${cable#*:}" dev "${cable%:*}"
  i=$((i + 1))
done
export OPENATCA_DATA="$dir/root"
sh "$dir/run.sh"
sync
poweroff -f
INIT
  chmod 755 "$root/init"
  (cd "$root" && find . | cpio -o -H newc --quiet | gzip -1) >"$out/initrd.gz"
  echo "guest boot files: $(du -sm "$root" | cut -f1) MiB unpacked"
  ;;
disk)
  # The data root every program of a machine is given, empty but for its mark.
  mkdir -m 700 "$3/root"
  printf 'openatca-data-root-v1\n' >"$3/root/.openatca-data-root"
  chmod 600 "$3/root/.openatca-data-root"
  truncate -s 3G "$2"
  mkfs.ext4 -q -F -d "$3" "$2"
  loop=$(losetup --find --show --direct-io=on "$2")
  dmsetup create "$1" --table "0 $(blockdev --getsz "$loop") linear $loop 0"
  ;;
clean)
  for name in "$@"; do
    loop=$(dmsetup deps -o devname "$name" 2>/dev/null | grep -o 'loop[0-9]*') || continue
    dmsetup resume "$name" || true
    dmsetup remove --retry "$name" || true
    losetup -d "/dev/$loop" || true
  done
  ;;
esac
