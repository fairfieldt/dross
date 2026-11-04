// Module oscar: what this program was given. Files are in the directory it has as `files`, relative to that.
#include "py/mphal.h"
#include "py/objstr.h"
#include "py/runtime.h"

#include "oscar.h"

static void check(int error) {
    if (error != 0) {
        mp_raise_msg_varg(&mp_type_OSError, MP_ERROR_TEXT("%s"), oscar_error_text(error));
    }
}

static mp_obj_t oscar_read(mp_obj_t path) {
    size_t length = 0;
    int error = 0;
    char *text = oscar_read_all(mp_obj_str_get_str(path), &length, &error);
    if (text == NULL) {
        check(error);
    }
    mp_obj_t result = mp_obj_new_bytes((const byte *)text, length);
    oscar_free_all(text, length);
    return result;
}
static MP_DEFINE_CONST_FUN_OBJ_1(oscar_read_obj, oscar_read);

static mp_obj_t oscar_write(mp_obj_t path, mp_obj_t data) {
    mp_buffer_info_t buffer;
    mp_get_buffer_raise(data, &buffer, MP_BUFFER_READ);
    check(oscar_write_all(mp_obj_str_get_str(path), buffer.buf, buffer.len));
    return mp_const_none;
}
static MP_DEFINE_CONST_FUN_OBJ_2(oscar_write_obj, oscar_write);

static mp_obj_t oscar_remove_file(mp_obj_t path) {
    check(oscar_remove(mp_obj_str_get_str(path)));
    return mp_const_none;
}
static MP_DEFINE_CONST_FUN_OBJ_1(oscar_remove_obj, oscar_remove_file);

static mp_obj_t oscar_mkdir(mp_obj_t path) {
    check(oscar_make_directory(mp_obj_str_get_str(path)));
    return mp_const_none;
}
static MP_DEFINE_CONST_FUN_OBJ_1(oscar_mkdir_obj, oscar_mkdir);

static void add_entry(void *context, const char *name, size_t length, int is_directory) {
    mp_obj_t row[2] = {mp_obj_new_str(name, length), mp_obj_new_bool(is_directory)};
    mp_obj_list_append(MP_OBJ_FROM_PTR(context), mp_obj_new_tuple(2, row));
}

static mp_obj_t oscar_listdir(size_t n_args, const mp_obj_t *args) {
    mp_obj_t list = mp_obj_new_list(0, NULL);
    check(oscar_list(n_args ? mp_obj_str_get_str(args[0]) : "", add_entry, MP_OBJ_TO_PTR(list)));
    return list;
}
static MP_DEFINE_CONST_FUN_OBJ_VAR_BETWEEN(oscar_listdir_obj, 0, 1, oscar_listdir);

static mp_obj_t oscar_ticks_ms(void) {
    return mp_obj_new_int_from_ull(oscar_clock_ns() / 1000000);
}
static MP_DEFINE_CONST_FUN_OBJ_0(oscar_ticks_ms_obj, oscar_ticks_ms);

static mp_obj_t oscar_sleep(mp_obj_t ms) {
    oscar_sleep_ms(mp_obj_get_int(ms));
    return mp_const_none;
}
static MP_DEFINE_CONST_FUN_OBJ_1(oscar_sleep_obj, oscar_sleep);

static const mp_rom_map_elem_t oscar_globals_table[] = {
    {MP_ROM_QSTR(MP_QSTR___name__), MP_ROM_QSTR(MP_QSTR_oscar)},
    {MP_ROM_QSTR(MP_QSTR_read), MP_ROM_PTR(&oscar_read_obj)},
    {MP_ROM_QSTR(MP_QSTR_write), MP_ROM_PTR(&oscar_write_obj)},
    {MP_ROM_QSTR(MP_QSTR_remove), MP_ROM_PTR(&oscar_remove_obj)},
    {MP_ROM_QSTR(MP_QSTR_mkdir), MP_ROM_PTR(&oscar_mkdir_obj)},
    {MP_ROM_QSTR(MP_QSTR_listdir), MP_ROM_PTR(&oscar_listdir_obj)},
    {MP_ROM_QSTR(MP_QSTR_ticks_ms), MP_ROM_PTR(&oscar_ticks_ms_obj)},
    {MP_ROM_QSTR(MP_QSTR_sleep_ms), MP_ROM_PTR(&oscar_sleep_obj)},
};
static MP_DEFINE_CONST_DICT(oscar_globals, oscar_globals_table);

const mp_obj_module_t oscar_module = {
    .base = {&mp_type_module},
    .globals = (mp_obj_dict_t *)&oscar_globals,
};
MP_REGISTER_MODULE(MP_QSTR_oscar, oscar_module);
