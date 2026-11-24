#include <avif/avif.h>
#include <webp/decode.h>
#include <webp/encode.h>
#include <opus/opus.h>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/channel_layout.h>
#include <libavutil/mem.h>
}
#include <cmath>
#include <cstdio>
#include <cstring>
#include <ctime>

extern "C" int ladybird_codecs_probe(unsigned char const* avif_bytes, size_t avif_length)
{
    std::tm utc {};
    utc.tm_year = 100;
    utc.tm_mon = 1;
    utc.tm_mday = 29;
    utc.tm_hour = 24;
    if (std::mktime(&utc) != 951868800 || utc.tm_mon != 2 || utc.tm_mday != 1 || utc.tm_hour != 0 || utc.tm_isdst != 0) return 17;
    utc = {};
    utc.tm_year = 70;
    utc.tm_mday = 1;
    utc.tm_sec = -1;
    if (std::mktime(&utc) != -1 || utc.tm_year != 69 || utc.tm_mon != 11 || utc.tm_mday != 31 || utc.tm_sec != 59) return 18;
    unsigned char pixels[] = {255,0,0,255, 0,255,0,255, 0,0,255,255, 255,255,255,255};
    unsigned char* encoded = nullptr;
    size_t encoded_size = WebPEncodeLosslessRGBA(pixels, 2, 2, 8, &encoded);
    if (!encoded_size) return 1;
    int width = 0, height = 0;
    auto* decoded = WebPDecodeRGBA(encoded, encoded_size, &width, &height);
    if (!decoded || width != 2 || height != 2 || std::memcmp(decoded, pixels, sizeof(pixels))) return 2;
    WebPFree(decoded);
    WebPFree(encoded);
    auto* decoder = avifDecoderCreate();
    auto* image = avifImageCreateEmpty();
    decoder->codecChoice = AVIF_CODEC_CHOICE_DAV1D;
    decoder->maxThreads = 2;
    if (avifDecoderReadMemory(decoder, image, avif_bytes, avif_length) != AVIF_RESULT_OK
        || image->width != 1 || image->height != 1) return 3;
    avifRGBImage rgb {};
    avifRGBImageSetDefaults(&rgb, image);
    rgb.depth = 8;
    rgb.format = AVIF_RGB_FORMAT_RGBA;
    avifRGBImageAllocatePixels(&rgb);
    if (!rgb.pixels || avifImageYUVToRGB(image, &rgb) != AVIF_RESULT_OK) return 4;
    // The upstream fixture uses lossy default quality; its white decodes to 253.
    // Independently checked with Pillow: results/ladybird/continuation/dependencies/avif-reference.json.
    unsigned char expected_rgba[] = {253, 253, 253, 255};
    if (std::memcmp(rgb.pixels, expected_rgba, sizeof(expected_rgba))) return 5;
    avifRGBImageFreePixels(&rgb);
    avifImageDestroy(image);
    avifDecoderDestroy(decoder);
    std::puts("native-codecs: WebP lossless roundtrip and AVIF/dav1d white pixel passed");

    int error = 0;
    auto* encoder = opus_encoder_create(48000, 1, OPUS_APPLICATION_AUDIO, &error);
    if (!encoder || error != OPUS_OK) return 6;
    opus_int16 samples[960];
    for (int i = 0; i < 960; ++i) samples[i] = static_cast<opus_int16>(12000 * std::sin(i * 0.04));
    unsigned char packet_data[4096] {};
    int packet_size = opus_encode(encoder, samples, 960, packet_data, sizeof(packet_data));
    opus_encoder_destroy(encoder);
    if (packet_size <= 0) return 7;
    auto* opus_decoder = opus_decoder_create(48000, 1, &error);
    opus_int16 output[960];
    if (!opus_decoder || error != OPUS_OK || opus_decode(opus_decoder, packet_data, packet_size, output, 960, 0) != 960) return 8;
    opus_decoder_destroy(opus_decoder);
    int peak = 0;
    for (int sample : output) if (std::abs(sample) > peak) peak = std::abs(sample);
    if (peak < 1000) return 9;

    auto const* codec = avcodec_find_decoder(AV_CODEC_ID_OPUS);
    if (!codec) return 10;
    auto* context = avcodec_alloc_context3(codec);
    context->sample_rate = 48000;
    av_channel_layout_default(&context->ch_layout, 1);
    context->extradata = static_cast<unsigned char*>(av_mallocz(19 + AV_INPUT_BUFFER_PADDING_SIZE));
    context->extradata_size = 19;
    if (!context->extradata) return 11;
    std::memcpy(context->extradata, "OpusHead", 8);
    context->extradata[8] = 1;
    context->extradata[9] = 1;
    context->extradata[12] = 0x80;
    context->extradata[13] = 0xbb;
    if (avcodec_open2(context, codec, nullptr) < 0) return 12;
    auto* packet = av_packet_alloc();
    auto* frame = av_frame_alloc();
    if (!packet || !frame || av_new_packet(packet, packet_size) < 0) return 13;
    std::memcpy(packet->data, packet_data, packet_size);
    if (avcodec_send_packet(context, packet) < 0 || avcodec_receive_frame(context, frame) < 0
        || frame->nb_samples != 960 || frame->ch_layout.nb_channels != 1 || frame->format != AV_SAMPLE_FMT_FLTP) return 14;
    auto* floats = reinterpret_cast<float const*>(frame->data[0]);
    float float_peak = 0;
    for (int i = 0; i < frame->nb_samples; ++i) {
        if (!std::isfinite(floats[i])) return 15;
        float_peak = std::fmax(float_peak, std::fabs(floats[i]));
    }
    if (float_peak < 0.03f) return 16;
    av_frame_free(&frame);
    av_packet_free(&packet);
    avcodec_free_context(&context);
    std::puts("native-codecs: Opus encoding and independent FFmpeg audio decoding passed");
    return 0;
}
