idf_component_register(REQUIRES mbedtls)

# ESP-IDF 5.5.6 has no Kconfig switches for these mbedTLS 3 options.
if(IDF_VERSION_MAJOR EQUAL 5 AND CONFIG_MBEDTLS_TLS_DISABLED)
    target_compile_definitions(mbedcrypto PUBLIC
        MBEDTLS_USER_CONFIG_FILE="${CMAKE_CURRENT_LIST_DIR}/lite.h")
endif()
