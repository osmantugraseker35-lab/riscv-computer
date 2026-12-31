#include <stdio.h>
#include <sys/utsname.h>

int main(void) {
    struct utsname sistem;
    uname(&sistem);
    printf("Merhaba! %s %s, %s\n", sistem.sysname, sistem.release, sistem.machine);
    return 0;
}
