cmake_minimum_required(VERSION 3.15)
project(project_workflow LANGUAGES C)

add_executable(calculator main.c arithmetic.c)
target_compile_features(calculator PRIVATE c_std_99)

enable_testing()
add_test(NAME arithmetic COMMAND calculator arithmetic)
add_test(NAME arithmetic_extra COMMAND calculator arithmetic_extra)
