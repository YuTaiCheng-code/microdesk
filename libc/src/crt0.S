/* libcmini 启动代码：内核直接 iretq 到 _start，rdi = 启动参数（角色），
   栈上没有 argc/argv，因此 main 的签名是 int main(long arg)。 */
.global _start
.global __libc_exit
.text
_start:
    xor %rbp, %rbp
    and $-16, %rsp
    sub $16, %rsp
    mov %rdi, %rdi          /* 透传角色参数 */
    call main
    mov %eax, %edi
__libc_exit:
    mov $4, %eax            /* SYS_EXIT */
    int $0x80
1:  hlt
    jmp 1b
