#ifndef _MICRODESK_H
#define _MICRODESK_H
/* 本 OS 特有的底层接口（libcmini 扩展） */
long ep_send(int slot, const void *buf);
long ep_recv(int slot, void *buf);
long ep_try_recv(int slot, void *buf);
long fs_list(long idx, char *buf, long len);
long fork(void);
long wait(long pid);
long execve(const char *path, long nlen, long arg);
long execve_arg(const char *path, long nlen, long arg, const char *opt, long optlen);
long fs_read(const char *name, long nlen, void *buf, long max);
long fs_write(const char *name, long nlen, const void *buf, long len);
long fs_stat(const char *name, long nlen);
long fs_delete(const char *name, long nlen);
long vol_list(long vol, long idx, char *buf, long len);
long vol_read(long vol, const char *name, long nlen, void *buf, long max);
long vol_write(long vol, const char *name, long nlen, const void *buf, long len);
long vol_stat(long vol, const char *name, long nlen);
long vol_delete(long vol, const char *name, long nlen);
long net_submit(long op, long a, long b, const void *data, long len);
long sock_socket(long ty);
long sock_bind(long fd, unsigned int ip, long port);
long sock_listen(long fd, long backlog);
long sock_connect(long fd, unsigned int ip, long port);
long sock_accept(long fd);
long sock_sendto(long fd, unsigned int ip, long port, const void *buf, long len);
long sock_recv(long fd, void *buf, long cap);
long sock_recvfrom(long fd, void *buf, long cap, void *src);
long sock_tx(long fd);
long sock_rx(long fd);
long sock_recv_off(long fd);
long sock_close(long fd);
long sock_name(long fd, long peer, void *sa);
long sock_shutdown(long fd, long how);
long net_result(long id, void *buf, long len);
/* 窗口服务绘图原语（写 dev/wm，坐标为窗口内容区左上角为原点） */
long wm_pixel(long id, long x, long y, long color);
long wm_rect(long id, long x, long y, long w, long h, long color);
long wm_rect_fill(long id, long x, long y, long w, long h, long color);
long wm_tri(long id, long x1, long y1, long x2, long y2, long x3, long y3, long color);
long wm_tri_outline(long id, long x1, long y1, long x2, long y2, long x3, long y3, long color);
long wm_slider(long id, long x, long y, long w, long min, long max, long val, long color);
long wm_input(long id, long x, long y, long w, long h, long color, const char *text);
#endif
