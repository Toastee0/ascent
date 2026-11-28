/*
 * Ascent DOS link layout (consumed by rust-lld, then converted to LE by elf2le).
 *
 * Two LE objects are produced:
 *   object 1  (code, R+X, 32-bit)  linked at 0x10000000: .text + .rodata
 *   object 2  (data, R+W, 32-bit)  linked at 0x20000000: .data + .bss + stack
 *
 * The link addresses are arbitrary: DOS/32A loads each object wherever it gets
 * memory and applies LE fixups (elf2le generates them from --emit-relocs).
 * The 256MB gap lets elf2le classify any address unambiguously.
 * Two objects are required because DOS/32A gives the EIP object a code
 * selector and the ESP object a data selector (both flat, base 0, 4GB).
 */
ENTRY(_start)

STACK_SIZE = 256K;

SECTIONS
{
    . = 0x10000000;
    __code_start = .;
    .text : {
        KEEP(*(.text.start))
        *(.text .text.*)
    }
    .rodata : ALIGN(16) {
        *(.rodata .rodata.*)
    }
    __code_end = .;

    . = 0x20000000;
    __data_start = .;
    .data : ALIGN(16) {
        *(.data .data.*)
        *(.data.rel.ro .data.rel.ro.*)
        *(.got .got.plt)
    }
    .bss (NOLOAD) : ALIGN(16) {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(16);
        __stack_bottom = .;
        . += STACK_SIZE;
        __stack_top = .;
        __bss_end = .;
    }
    __data_end = .;

    /DISCARD/ : {
        *(.eh_frame .eh_frame_hdr .eh_frame.*)
        *(.note .note.*)
        *(.comment)
        *(.interp .dynamic .dynsym .dynstr .hash .gnu.hash)
    }
}
