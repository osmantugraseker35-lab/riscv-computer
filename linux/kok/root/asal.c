#include <stdio.h>
#include <stdlib.h>
#include <time.h>

/* Verilen sayıya kadar olan asalları sayar: ./asal 1000000 */
int main(int argc, char **argv) {
    long son = argc > 1 ? atol(argv[1]) : 1000000, adet = 0;
    char *elek = calloc(son + 1, 1);
    clock_t basla = clock();
    for (long i = 2; i <= son; i++) {
        if (elek[i]) continue;
        adet++;
        for (long j = i * i; j <= son; j += i) elek[j] = 1;
    }
    printf("%ld sayıya kadar %ld asal, %.2f saniye\n", son, adet, (double)(clock() - basla) / CLOCKS_PER_SEC);
    return 0;
}
