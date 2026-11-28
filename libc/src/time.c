#include <time.h>
#include <unistd.h>
time_t time(time_t *t) {
    time_t v = (time_t)(uptime_ms() / 1000);
    if (t) *t = v;
    return v;
}
