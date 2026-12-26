.syntax unified
.thumb
.word 0x20010000
.word start
.thumb_func
.global start
start:
.rept 128
adds r0, #1
.endr
b .
