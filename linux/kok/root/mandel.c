#include <stdio.h>

int main(void) {
    for (int satir = 0; satir < 32; satir++) {
        for (int sutun = 0; sutun < 78; sutun++) {
            double a = sutun / 26.0 - 2.2, b = satir / 13.0 - 1.2, x = 0, y = 0;
            int tur = 0;
            while (x * x + y * y < 4 && tur < 230) {
                double yeni = x * x - y * y + a;
                y = 2 * x * y + b;
                x = yeni;
                tur++;
            }
            printf("\033[48;5;%dm ", tur == 230 ? 16 : 17 + tur % 214);
        }
        printf("\033[0m\n");
    }
    return 0;
}
