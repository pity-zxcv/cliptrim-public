using System.Text;

namespace ClipTrim.Media.Tests;

/// <summary>
/// 試験用の ffprobe JSON を組み立てる。実素材と同じ形（pos/size/nb_frames が文字列）を再現する。
/// </summary>
internal static class ProbeJson
{
    public static string Build(
        string formatName = "mov,mp4,m4a,3gp,3g2,mj2",
        string videoCodec = "hevc",
        string videoProfile = "Main",
        string pixelFormat = "yuv420p",
        string videoCodecTag = "hev1",
        int hasBFrames = 0,
        string colorTransfer = "bt709",
        string rFrameRate = "240/1",
        string averageFrameRate = "240/1",
        int videoStreamCount = 1,
        int audioStreamCount = 1,
        string audioCodec = "aac",
        string audioProfile = "LC",
        int videoWidth = 2560,
        int videoHeight = 1440,
        int extradataSize = 119,
        int level = 156)
    {
        var builder = new StringBuilder();
        builder.Append("{\"streams\":[");
        var streamIndex = 0;

        for (var i = 0; i < videoStreamCount; i++)
        {
            if (streamIndex > 0) builder.Append(',');
            builder.Append($$$"""
                {"index":{{{streamIndex}}},"codec_name":"{{{videoCodec}}}","codec_long_name":"H.265 / HEVC","profile":"{{{videoProfile}}}","codec_type":"video","codec_tag_string":"{{{videoCodecTag}}}","codec_tag":"0x31766568","width":{{{videoWidth}}},"height":{{{videoHeight}}},"coded_width":{{{videoWidth}}},"coded_height":{{{videoHeight}}},"has_b_frames":{{{hasBFrames}}},"sample_aspect_ratio":"1:1","display_aspect_ratio":"16:9","pix_fmt":"{{{pixelFormat}}}","level":{{{level}}},"color_range":"tv","color_space":"bt709","color_transfer":"{{{colorTransfer}}}","color_primaries":"bt709","r_frame_rate":"{{{rFrameRate}}}","avg_frame_rate":"{{{averageFrameRate}}}","time_base":"1/15360","start_pts":0,"duration_ts":2750464,"duration":"179.066667","bit_rate":"106079806","nb_frames":"42976","extradata_size":{{{extradataSize}}},"disposition":{"default":1},"tags":{"language":"und","handler_name":"VideoHandler"}}
                """);
            streamIndex++;
        }

        for (var i = 0; i < audioStreamCount; i++)
        {
            if (streamIndex > 0) builder.Append(',');
            builder.Append($$$"""
                {"index":{{{streamIndex}}},"codec_name":"{{{audioCodec}}}","codec_long_name":"AAC","profile":"{{{audioProfile}}}","codec_type":"audio","codec_tag_string":"mp4a","codec_tag":"0x6134706d","sample_fmt":"fltp","sample_rate":"48000","channels":2,"channel_layout":"stereo","initial_padding":0,"time_base":"1/48000","start_pts":0,"duration_ts":8594432,"duration":"179.050667","bit_rate":"163925","nb_frames":"8393","extradata_size":5,"disposition":{"default":1},"tags":{"language":"und","handler_name":"SoundHandler","name":"Track1"}}
                """);
            streamIndex++;
        }

        builder.Append("],\"format\":");
        builder.Append($$$"""
            {"filename":"D:\\obs\\sample.mp4","nb_streams":{{{streamIndex}}},"format_name":"{{{formatName}}}","format_long_name":"QuickTime / MOV","start_time":"0.000000","duration":"179.066667","size":"2378388311","bit_rate":"106257109","probe_score":100,"tags":{"major_brand":"isom","minor_version":"512","compatible_brands":"isomiso2mp41","encoder":"Lavf61.1.100"}}
            """);
        builder.Append('}');
        return builder.ToString();
    }
}
