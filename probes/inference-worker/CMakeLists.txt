cmake_minimum_required(VERSION 3.20)
project(mon_pcm_tests LANGUAGES CXX)
enable_testing()
add_executable(mon_pcm_input_test pcm-input-test.cpp)
target_compile_features(mon_pcm_input_test PRIVATE cxx_std_17)
# Assertions are the test oracle, including when using a Release generator.
if(MSVC)
  target_compile_options(mon_pcm_input_test PRIVATE /UNDEBUG)
else()
  target_compile_options(mon_pcm_input_test PRIVATE -UNDEBUG)
endif()
add_test(NAME canonical_pcm_range COMMAND mon_pcm_input_test)

add_executable(mon_sense_voice_text_test sense-voice-text-test.cpp)
target_compile_features(mon_sense_voice_text_test PRIVATE cxx_std_17)
if(MSVC)
  target_compile_options(mon_sense_voice_text_test PRIVATE /UNDEBUG /utf-8)
else()
  target_compile_options(mon_sense_voice_text_test PRIVATE -UNDEBUG)
endif()
add_test(NAME sense_voice_text COMMAND mon_sense_voice_text_test)

add_executable(mon_byte_pieces_test byte-pieces-test.cpp)
target_compile_features(mon_byte_pieces_test PRIVATE cxx_std_17)
if(MSVC)
  target_compile_options(mon_byte_pieces_test PRIVATE /UNDEBUG)
else()
  target_compile_options(mon_byte_pieces_test PRIVATE -UNDEBUG)
endif()
add_test(NAME byte_pieces COMMAND mon_byte_pieces_test)

# Reuse the pinned nlohmann header already acquired for the production workers.
# Tests never fetch dependencies or require model weights.
set(MON_JSON_INCLUDE_DIR "" CACHE PATH "Directory containing the pinned json.hpp")
if(MON_JSON_INCLUDE_DIR)
  find_package(Python3 REQUIRED COMPONENTS Interpreter)
  add_executable(mon_worker_protocol_test worker-protocol-test.cpp)
  target_include_directories(mon_worker_protocol_test PRIVATE "${MON_JSON_INCLUDE_DIR}")
  target_compile_features(mon_worker_protocol_test PRIVATE cxx_std_17)
  if(MSVC)
    target_compile_options(mon_worker_protocol_test PRIVATE /utf-8)
    target_link_options(mon_worker_protocol_test PRIVATE "/MANIFESTINPUT:${CMAKE_CURRENT_SOURCE_DIR}/windows.manifest")
  endif()
  add_test(NAME resident_log_paths COMMAND "${Python3_EXECUTABLE}" -X utf8
    "${CMAKE_CURRENT_SOURCE_DIR}/../../tests/check_worker_log_paths.py" "$<TARGET_FILE:mon_worker_protocol_test>")
  set_tests_properties(resident_log_paths PROPERTIES TIMEOUT 30)
endif()

# The real transducer worker with a stand-in sherpa library that returns
# synthetic segments and tokens.
set(MON_SHERPA_INCLUDE_DIR "" CACHE PATH "Directory containing the pinned sherpa-onnx c-api.h")
if(MON_JSON_INCLUDE_DIR AND MON_SHERPA_INCLUDE_DIR)
  add_library(mon_transducer_test_library SHARED transducer-test-library.cpp)
  target_include_directories(mon_transducer_test_library PRIVATE "${MON_SHERPA_INCLUDE_DIR}")
  target_compile_features(mon_transducer_test_library PRIVATE cxx_std_17)
  # The worker accepts only this file name on Windows.
  set_target_properties(mon_transducer_test_library PROPERTIES
    PREFIX "" OUTPUT_NAME sherpa-onnx-c-api WINDOWS_EXPORT_ALL_SYMBOLS ON)
  add_executable(mon_transducer_test_worker transducer-main.cpp)
  target_include_directories(mon_transducer_test_worker PRIVATE "${MON_JSON_INCLUDE_DIR}" "${MON_SHERPA_INCLUDE_DIR}")
  target_compile_features(mon_transducer_test_worker PRIVATE cxx_std_17)
  target_link_libraries(mon_transducer_test_worker PRIVATE ${CMAKE_DL_LIBS})
  if(MSVC)
    target_compile_options(mon_transducer_test_worker PRIVATE /utf-8)
    target_link_options(mon_transducer_test_worker PRIVATE "/MANIFESTINPUT:${CMAKE_CURRENT_SOURCE_DIR}/windows.manifest")
  endif()
  add_test(NAME transducer_utterances COMMAND "${Python3_EXECUTABLE}" -X utf8
    "${CMAKE_CURRENT_SOURCE_DIR}/../../tests/check_transducer_segments.py"
    "$<TARGET_FILE:mon_transducer_test_worker>" "$<TARGET_FILE:mon_transducer_test_library>")
  set_tests_properties(transducer_utterances PROPERTIES TIMEOUT 60)
endif()
