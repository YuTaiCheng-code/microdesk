CARGO := $(HOME)/.cargo/bin/cargo
LD    := ld
BUILD := build
ISO   := $(BUILD)/microkernel.iso
DISK  := $(BUILD)/disk.img
TARGET := x86_64-unknown-none

.PHONY: all kernel user bsh libcobjs iso run test clean disk so
disk: $(DISK)

all: iso

kernel:
	cd kernel && $(CARGO) build --release
	mkdir -p $(BUILD)
	cp kernel/target/$(TARGET)/release/microkernel $(BUILD)/kernel.elf

user:
	cd user && $(CARGO) build --release
	mkdir -p $(BUILD)
	cp user/target/$(TARGET)/release/init $(BUILD)/init.elf

CC      := gcc
CFLAGS  := -m64 -ffreestanding -nostdlib -fno-builtin -fno-stack-protector \
           -mno-red-zone -fno-pie -fno-asynchronous-unwind-tables -O2 \
           -Ilibc/include -Wno-unused-parameter
COBJ    := $(BUILD)/c

libcobjs:
	@mkdir -p $(COBJ)
	@for f in libc/src/*.c; do \
		echo "  CC $$f"; $(CC) $(CFLAGS) -c $$f -o $(COBJ)/$$(basename $$f .c).o || exit 1; \
	done
	$(CC) -m64 -c libc/src/crt0.S -o $(COBJ)/crt0.o

GNUCFLAGS := $(CFLAGS) -Ignu/compat -Wno-implicit-function-declaration -Wno-int-conversion

gnuobjs:
	@mkdir -p $(COBJ)
	$(CC) $(GNUCFLAGS) -Dmain=gnu_echo_main -Dusage=gnu_echo_usage -c gnu/src/echo.c -o $(COBJ)/gnu_echo.o
	$(CC) $(GNUCFLAGS) -Dmain=gnu_cat_main -Dusage=gnu_cat_usage -c gnu/src/cat.c  -o $(COBJ)/gnu_cat.o
	$(CC) $(GNUCFLAGS) -c gnu/util_gnu.c -o $(COBJ)/gnu_util.o

bsh: libcobjs gnuobjs
	$(CC) $(CFLAGS) -c csh/bsh.c -o $(COBJ)/bsh.o
	$(LD) -static -no-pie -T csh/link.ld -o $(BUILD)/bsh.elf $(COBJ)/crt0.o $(COBJ)/bsh.o \
		$(COBJ)/sys.o $(COBJ)/string.o $(COBJ)/malloc.o $(COBJ)/stdio.o $(COBJ)/fs.o $(COBJ)/time.o \
		$(COBJ)/gnu_echo.o $(COBJ)/gnu_cat.o $(COBJ)/gnu_util.o

so: $(DISK)
	@mkdir -p $(BUILD)
	gcc -m64 -O2 -fPIC -shared -nostdlib -fno-stack-protector -o $(BUILD)/hello.so lib/dl/hello.c
	mcopy -o -i $(DISK) $(BUILD)/hello.so ::/HELLO.SO

iso: kernel user bsh so
	rm -rf $(BUILD)/iso
	mkdir -p $(BUILD)/iso/boot/grub
	cp $(BUILD)/kernel.elf $(BUILD)/iso/boot/kernel.elf
	cp $(BUILD)/init.elf   $(BUILD)/iso/boot/init.elf
	cp $(BUILD)/bsh.elf    $(BUILD)/iso/boot/bsh.elf
	cp boot/grub.cfg       $(BUILD)/iso/boot/grub/grub.cfg
	grub-mkrescue -d /usr/lib/grub/i386-pc \
		-o $(ISO) $(BUILD)/iso

$(DISK):
	mkdir -p $(BUILD)
	dd if=/dev/zero of=$(DISK) bs=1M count=16 status=none
	mkfs.vfat -F 16 -n MICRODESK $(DISK) >/dev/null

QEMU = qemu-system-x86_64 -cdrom $(ISO) -m 256 -display none -no-reboot \
	-drive file=$(DISK),format=raw,if=ide,file.locking=off \
	-netdev user,id=n0 -device ne2k_isa,iobase=0x300,irq=9,netdev=n0 \
	-device isa-debug-exit,iobase=0xf4,iosize=0x04

run: iso $(DISK)
	qemu-system-x86_64 -cdrom $(ISO) -m 256 \
		-drive file=$(DISK),format=raw,if=ide,file.locking=off \
		-netdev user,id=n0 -device ne2k_isa,iobase=0x300,irq=9,netdev=n0

test: iso $(DISK)
	bash scripts/run_test.sh

clean:
	rm -rf $(BUILD) kernel/target user/target
