#pragma once
#include <stdio.h>
#include <sys/types.h>
#include <sys/stat.h>
int ladybird_curl_file_open(char const*,int,...);
int ladybird_curl_file_close(int);
ssize_t ladybird_curl_file_read(int,void*,size_t);
ssize_t ladybird_curl_file_write(int,void const*,size_t);
off_t ladybird_curl_file_seek(int,off_t,int);
int ladybird_curl_file_stat(int,struct stat*);
int ladybird_curl_path_stat(char const*,struct stat*);
int ladybird_curl_stream_stat(FILE*,struct stat*);
int ladybird_curl_rename(char const*,char const*);
int ladybird_curl_unlink(char const*);
