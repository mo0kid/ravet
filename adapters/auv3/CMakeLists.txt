cmake_minimum_required(VERSION 3.25)
project(ravet_auv3 LANGUAGES C CXX OBJC OBJCXX)
if(NOT APPLE)
    message(FATAL_ERROR "AUv3 requires an Apple platform")
endif()
set(CMAKE_CXX_STANDARD 23)
set(CMAKE_OBJCXX_STANDARD 23)
if(NOT CMAKE_OSX_DEPLOYMENT_TARGET)
    # MIDI event lists, MIDIOutputEventListBlock and AudioUnitMIDIProtocol need macOS 12.
    set(CMAKE_OSX_DEPLOYMENT_TARGET 12.0)
endif()
set(ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../..")
include_directories("${ROOT}/crates/ravet-plugin/include" "${ROOT}/crates/ravet-native/include")

# Tools that need no product: the table metadata reader, the mock products
# (shared with the AUv2 adapter) and the contract and host-check programs.
add_executable(ravet_auv3_metadata "${ROOT}/adapters/auv2/metadata.cpp")
foreach(mock IN ITEMS effect instrument midi sidechain stems midi2)
    add_library(ravet_auv3_mock_${mock} SHARED "${ROOT}/tools/au-plugin-validation/mock.cpp")
endforeach()
target_compile_definitions(ravet_auv3_mock_instrument PRIVATE RAVET_MOCK_INSTRUMENT=1)
target_compile_definitions(ravet_auv3_mock_midi PRIVATE RAVET_MOCK_MIDI=1)
target_compile_definitions(ravet_auv3_mock_sidechain PRIVATE RAVET_MOCK_SIDECHAIN=1)
target_compile_definitions(ravet_auv3_mock_stems PRIVATE RAVET_MOCK_STEMS=1)
target_compile_definitions(ravet_auv3_mock_midi2 PRIVATE RAVET_MOCK_MIDI2=1)
set(RAVET_AUV3_FRAMEWORKS "-framework Cocoa" "-framework AudioToolbox" "-framework AVFoundation"
    "-framework CoreAudioKit" "-framework CoreMIDI")
add_executable(ravet_auv3_contracts "${ROOT}/tools/auv3-plugin-validation/contracts.mm")
target_compile_options(ravet_auv3_contracts PRIVATE -fobjc-arc -Wall -Wextra)
target_link_libraries(ravet_auv3_contracts PRIVATE ${RAVET_AUV3_FRAMEWORKS})
add_executable(ravet_auv3_host_check "${ROOT}/tools/auv3-plugin-validation/host.mm")
target_compile_options(ravet_auv3_host_check PRIVATE -fobjc-arc -Wall -Wextra)
target_link_libraries(ravet_auv3_host_check PRIVATE ${RAVET_AUV3_FRAMEWORKS})

if(RAVET_PRODUCT_LIBRARY)
    if(NOT RAVET_AUV3_SUFFIX OR NOT RAVET_AUV3_PLIST OR NOT RAVET_AUV3_CONTAINER_PLIST)
        message(FATAL_ERROR "RAVET_AUV3_SUFFIX, RAVET_AUV3_PLIST and RAVET_AUV3_CONTAINER_PLIST are required")
    endif()
    # The adapter: the AUAudioUnit subclass and the principal classes, with
    # per-product Objective-C class names so several RAVET extensions can share
    # a process.
    add_library(ravet_auv3 SHARED RavetAUv3.mm)
    target_compile_options(ravet_auv3 PRIVATE -fobjc-arc -fapplication-extension -Wall -Wextra)
    target_compile_definitions(ravet_auv3 PRIVATE
        RAVET_AUV3_UNIT_CLASS=RavetAUv3Unit_${RAVET_AUV3_SUFFIX}
        RAVET_AUV3_VIEW_CLASS=RavetAUv3ViewController_${RAVET_AUV3_SUFFIX}
        RAVET_AUV3_FACTORY_CLASS=RavetAUv3Factory_${RAVET_AUV3_SUFFIX})
    target_link_libraries(ravet_auv3 PRIVATE "${RAVET_PRODUCT_LIBRARY}" ${RAVET_AUV3_FRAMEWORKS})
    target_link_options(ravet_auv3 PRIVATE -fapplication-extension)
    set_target_properties(ravet_auv3 PROPERTIES OUTPUT_NAME "ravet_auv3_${RAVET_AUV3_SUFFIX}"
        INSTALL_NAME_DIR "@rpath" BUILD_WITH_INSTALL_NAME_DIR TRUE
        BUILD_RPATH "@loader_path" INSTALL_RPATH "@loader_path")

    add_executable(ravet_auv3_extension MACOSX_BUNDLE Extension.c)
    target_link_libraries(ravet_auv3_extension PRIVATE ravet_auv3 "-framework Foundation")
    target_link_options(ravet_auv3_extension PRIVATE "-Wl,-e,_NSExtensionMain" -fapplication-extension)
    set_target_properties(ravet_auv3_extension PROPERTIES OUTPUT_NAME "RavetAUv3Extension"
        BUNDLE_EXTENSION appex MACOSX_BUNDLE_INFO_PLIST "${RAVET_AUV3_PLIST}"
        BUILD_RPATH "@executable_path/../Frameworks" INSTALL_RPATH "@executable_path/../Frameworks")

    add_executable(ravet_auv3_container MACOSX_BUNDLE Container.m)
    target_compile_options(ravet_auv3_container PRIVATE -fobjc-arc)
    target_link_libraries(ravet_auv3_container PRIVATE "-framework Foundation")
    set_target_properties(ravet_auv3_container PROPERTIES OUTPUT_NAME "RavetAUv3Container"
        MACOSX_BUNDLE_INFO_PLIST "${RAVET_AUV3_CONTAINER_PLIST}")
endif()
