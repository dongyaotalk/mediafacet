// Offline graph only. No microphone, default device playback or external files.
#import <AVFoundation/AVFoundation.h>
#include <stdio.h>
#include <string.h>

static int failure(const char *stage, NSError *error) {
    fprintf(stderr, "%s failed (code %ld)\n", stage, (long)error.code);
    return 1;
}

int main(void) {
    @autoreleasepool {
        const AVAudioFrameCount frames = 128;
        AVAudioEngine *engine = [AVAudioEngine new];
        AVAudioFormat *format = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000
                                                                              channels:1];
        NSError *error = nil;
        if (!format || ![engine enableManualRenderingMode:AVAudioEngineManualRenderingModeOffline
                                                   format:format
                                        maximumFrameCount:frames
                                                    error:&error]) {
            return failure("enable offline rendering", error);
        }

        // A nonzero first sample distinguishes the callback from an empty graph.
        AVAudioSourceNode *source = [[AVAudioSourceNode alloc]
            initWithFormat:format
            renderBlock:^OSStatus(BOOL *silent, const AudioTimeStamp *time,
                                  AVAudioFrameCount count, AudioBufferList *out) {
                (void)time;
                if (out->mNumberBuffers != 1 || !count || !out->mBuffers[0].mData ||
                    out->mBuffers[0].mDataByteSize < count * sizeof(float)) {
                    return kAudio_ParamError;
                }
                float *samples = out->mBuffers[0].mData;
                memset(samples, 0, count * sizeof(float));
                samples[0] = 0.25f;
                *silent = NO;
                return noErr;
            }];
        AVAudioPCMBuffer *buffer = [[AVAudioPCMBuffer alloc] initWithPCMFormat:format
                                                                 frameCapacity:frames];
        if (!source || !buffer) {
            return failure("allocate source or buffer", nil);
        }
        [engine attachNode:source];
        [engine connect:source to:engine.mainMixerNode format:format];
        if (![engine startAndReturnError:&error]) {
            return failure("start offline graph", error);
        }
        AVAudioEngineManualRenderingStatus result = [engine renderOffline:frames
                                                                toBuffer:buffer
                                                                   error:&error];
        [engine stop];
        if (result != AVAudioEngineManualRenderingStatusSuccess || buffer.frameLength != frames ||
            !buffer.floatChannelData || buffer.floatChannelData[0][0] != 0.25f) {
            return failure("verify rendered impulse", error);
        }
        puts("AVAudioEngine + AVAudioSourceNode: verified 128 offline frames at 48 kHz");
        return 0;
    }
}
