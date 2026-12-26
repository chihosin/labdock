.section .iram1,"ax",@progbits
.align 4
.literal .Lsp,second_stack+4096
.literal .Lheart,heartbeat+4
.global second
second:
 rsil a2,5
 l32r a1,.Lsp
 l32r a3,.Lheart
 movi a4,0
.global second_loop
second_loop:
 addi.n a4,a4,1
 s32i.n a4,a3,0
 memw
 j second_loop
