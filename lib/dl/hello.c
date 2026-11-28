/* 最小共享库：用来验证 MICRODESK 的动态装载链路。
 *  - 代码必须是位置无关的（-fPIC），否则装到 USER_SO_BASE 后全是绝对地址；
 *  - hello_op 是一个初始化为"本库内部函数地址"的全局指针，
 *    ld 会为它生成 R_X86_64_RELATIVE 重定位——内核不处理就会跳到 0。
 */

static int add_impl(int a, int b) { return a + b; }
static int mul_impl(int a, int b) { return a * b; }

int (*hello_op)(int, int) = add_impl;
int (*hello_op2)(int, int) = mul_impl;

int hello_add(int a, int b) { return hello_op(a, b); }
int hello_mul(int a, int b) { return hello_op2(a, b); }

/* 导出数据，顺便测 .data 段装载 */
int hello_magic = 0x5EED;
