cmake_minimum_required(VERSION 3.16)
project(pogue-overlay VERSION 0.1.0 LANGUAGES C)

# A host needs only the core and, with SDL3, the helper:
#   add_subdirectory(pogue-overlay)
#   target_link_libraries(game PRIVATE pogue-overlay-sdl3)
string(COMPARE EQUAL "${CMAKE_SOURCE_DIR}" "${CMAKE_CURRENT_SOURCE_DIR}" main_project)
option(POGUE_OVERLAY_DEMO "Build the demo and the examples (needs OpenGL and Vulkan headers)" ${main_project})
option(POGUE_OVERLAY_FONTS "Build the fonts in; without them a host has to name one" ON)
set(POGUE_OVERLAY_LIBRARY "" CACHE FILEPATH "A ready-made libpogue_overlay.a, instead of building it with cargo")

set(CMAKE_C_STANDARD 11)
if(NOT CMAKE_BUILD_TYPE AND main_project)
  set(CMAKE_BUILD_TYPE Release)
endif()

add_library(pogue-overlay INTERFACE)
target_include_directories(pogue-overlay INTERFACE include)
if(POGUE_OVERLAY_LIBRARY)
  set(core ${POGUE_OVERLAY_LIBRARY})
else()
  find_program(CARGO cargo REQUIRED)
  set(core ${CMAKE_CURRENT_BINARY_DIR}/cargo/release/libpogue_overlay.a)
  if(NOT POGUE_OVERLAY_FONTS)
    set(no_fonts --no-default-features)
  endif()
  # cargo knows best what has to be built again
  add_custom_target(pogue-overlay-core
    COMMAND ${CARGO} build --locked --release --lib ${no_fonts}
      --manifest-path ${CMAKE_CURRENT_SOURCE_DIR}/core/Cargo.toml --target-dir ${CMAKE_CURRENT_BINARY_DIR}/cargo
    BYPRODUCTS ${core}
    USES_TERMINAL)
  add_dependencies(pogue-overlay pogue-overlay-core)
endif()
target_link_libraries(pogue-overlay INTERFACE ${core} m pthread ${CMAKE_DL_LIBS})

# Which program a controller is for. By itself it needs nothing else
find_package(Threads REQUIRED)
add_library(pogue-controllers STATIC controllers/pogue_controllers.c)
target_include_directories(pogue-controllers PUBLIC controllers)
target_link_libraries(pogue-controllers PUBLIC Threads::Threads)

# A runner's `update` command. By itself it needs nothing else
add_library(pogue-update STATIC update/pogue_update.c)
target_include_directories(pogue-update PUBLIC update)

if(NOT TARGET SDL3::SDL3)
  find_package(SDL3)
endif()
if(TARGET SDL3::SDL3)
  add_library(pogue-overlay-sdl3 STATIC sdl3/pogue_overlay_sdl3.c)
  target_include_directories(pogue-overlay-sdl3 PUBLIC sdl3)
  target_link_libraries(pogue-overlay-sdl3 PUBLIC pogue-overlay pogue-controllers SDL3::SDL3)
endif()

if(POGUE_OVERLAY_DEMO)
  add_compile_options(-Wall -Wextra -Wno-missing-field-initializers)
  set(OpenGL_GL_PREFERENCE GLVND)
  find_package(OpenGL REQUIRED)
  find_package(Vulkan REQUIRED)
  add_library(examples STATIC examples/pogue_overlay_gl.c examples/pogue_overlay_vulkan.c)
  target_include_directories(examples PUBLIC examples ${Vulkan_INCLUDE_DIRS})
  target_link_libraries(examples PUBLIC pogue-overlay)
  add_executable(pogue-overlay-demo demo/demo.c demo/draw_gl.c demo/draw_vulkan.c)
  target_link_libraries(pogue-overlay-demo PRIVATE pogue-overlay-sdl3 examples OpenGL::GL Vulkan::Vulkan)
  add_executable(minimal examples/minimal.c)
  target_link_libraries(minimal PRIVATE pogue-overlay-sdl3 examples OpenGL::GL)
endif()
