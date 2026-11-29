cmake_minimum_required(VERSION 3.20)
project(mon_whisper_whole_tests LANGUAGES C CXX)
enable_testing()

set(MON_WHISPER_SOURCE_DIR "" CACHE PATH "Pinned whisper.cpp source")
set(MON_JSON_INCLUDE_DIR "" CACHE PATH "Directory containing the pinned json.hpp")
if(NOT MON_WHISPER_SOURCE_DIR OR NOT MON_JSON_INCLUDE_DIR)
  message(FATAL_ERROR "MON_WHISPER_SOURCE_DIR and MON_JSON_INCLUDE_DIR are required")
endif()

find_package(Python3 REQUIRED COMPONENTS Interpreter)
set(BUILD_SHARED_LIBS OFF CACHE BOOL "Build static libraries for the whole-input worker")
set(WHISPER_BUILD_TESTS OFF)
set(WHISPER_BUILD_EXAMPLES OFF)
set(WHISPER_BUILD_SERVER OFF)
add_subdirectory("${MON_WHISPER_SOURCE_DIR}" pinned-whisper EXCLUDE_FROM_ALL)
add_executable(mon_whisper_whole_test_worker main.cpp ../inference-worker/whisper-whole.cpp)
target_include_directories(mon_whisper_whole_test_worker PRIVATE
  "${MON_JSON_INCLUDE_DIR}" "${CMAKE_CURRENT_SOURCE_DIR}/../inference-worker")
target_compile_features(mon_whisper_whole_test_worker PRIVATE cxx_std_17)
target_link_libraries(mon_whisper_whole_test_worker PRIVATE whisper)
if(MSVC)
  target_compile_options(mon_whisper_whole_test_worker PRIVATE /utf-8)
  target_link_options(mon_whisper_whole_test_worker PRIVATE
    "/MANIFESTINPUT:${CMAKE_CURRENT_SOURCE_DIR}/../inference-worker/windows.manifest")
endif()
add_test(NAME whisper_whole_protocol COMMAND "${Python3_EXECUTABLE}" -X utf8
  "${CMAKE_CURRENT_SOURCE_DIR}/../../tests/check_whisper_whole.py" "$<TARGET_FILE:mon_whisper_whole_test_worker>")
set_tests_properties(whisper_whole_protocol PROPERTIES TIMEOUT 180)
