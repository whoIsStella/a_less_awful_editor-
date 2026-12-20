#include "arithmetic.h"
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv) {
    int actual, expected;
    if (argc == 2 && strcmp(argv[1], "arithmetic") == 0) {
        actual = add(7, 5);
        expected = 12;
    } else if (argc == 2 && strcmp(argv[1], "arithmetic_extra") == 0) {
        actual = multiply(7, 5);
        expected = 35;
    } else {
        fputs("Choose arithmetic or arithmetic_extra.\n", stderr);
        return 2;
    }
    if (actual != expected) {
        fprintf(stderr, "%s FAIL (expected %d, got %d)\n", argv[1], expected, actual);
        return 1;
    }
    printf("%s PASS\n", argv[1]);
    return 0;
}
