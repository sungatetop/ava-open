//! 阿里云 DashScope 创作任务冒烟测试。
//!
//! 依次对阿里云支持的各个创作任务类型提交请求，验证请求构造与提交是否成功。
//! 运行：`cargo run -p ava-creative --example aliyun_smoke -- <api_key>`
//!
//! 注意：视频/驱动类任务为异步提交（返回 task_id），此处只验证"提交成功"，
//! 不等待生成完成，避免长时间阻塞。

use ava_creative::providers::aliyun::AliyunProvider;
use ava_creative::provider::CreativeProvider;
use ava_creative::types::{CreativeParams, CreativeTaskType};

fn print_result(name: &str, task_type: CreativeTaskType, r: &Result<String, String>) {
    match r {
        Ok(v) => println!("[OK]   {name} ({task_type:?}) -> {v}"),
        Err(e) => println!("[FAIL] {name} ({task_type:?}) -> {e}"),
    }
}

#[tokio::main]
async fn main() {
    let api_key = std::env::args()
        .nth(1)
        .unwrap_or_else(|| panic!("usage: aliyun_smoke <api_key>"));
    let provider = AliyunProvider {
        id: "aliyun".to_string(),
        api_key,
        base_url: "https://dashscope.aliyuncs.com/api/v1".to_string(),
    };

    // 图片生成（同步/多模态）。
    print_result(
        "text_to_image",
        CreativeTaskType::TextToImage,
        &provider
            .submit_task(
                CreativeTaskType::TextToImage,
                CreativeParams {
                    prompt: "一只可爱的橘猫坐在窗台上".to_string(),
                    model: Some("qwen-image-3.0".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 图生图（多模态）。
    print_result(
        "image_to_image",
        CreativeTaskType::TextImageToImage,
        &provider
            .submit_task(
                CreativeTaskType::TextImageToImage,
                CreativeParams {
                    prompt: "改成赛博朋克风格".to_string(),
                    model: Some("qwen-image-3.0".to_string()),
                    image_path: Some("https://dashscope.oss-cn-beijing.aliyuncs.com/images/dog_and_girl.jpeg".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 图像编辑。
    print_result(
        "image_edit",
        CreativeTaskType::ImageEdit,
        &provider
            .submit_task(
                CreativeTaskType::ImageEdit,
                CreativeParams {
                    prompt: "把背景换成海边".to_string(),
                    model: Some("qwen-image-3.0".to_string()),
                    image_path: Some("https://dashscope.oss-cn-beijing.aliyuncs.com/images/dog_and_girl.jpeg".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 文生视频（异步）。
    print_result(
        "text_to_video",
        CreativeTaskType::TextToVideo,
        &provider
            .submit_task(
                CreativeTaskType::TextToVideo,
                CreativeParams {
                    prompt: "一匹骏马在草原上奔跑".to_string(),
                    model: Some("wan2.7-t2v-2026-06-12".to_string()),
                    duration: Some(5),
                    aspect_ratio: Some("720P".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 图生视频（异步）。
    print_result(
        "image_to_video",
        CreativeTaskType::TextImageToVideo,
        &provider
            .submit_task(
                CreativeTaskType::TextImageToVideo,
                CreativeParams {
                    prompt: "让画面中的女孩微笑".to_string(),
                    model: Some("happyhorse-1.1-i2v".to_string()),
                    image_path: Some("https://dashscope.oss-cn-beijing.aliyuncs.com/images/dog_and_girl.jpeg".to_string()),
                    duration: Some(5),
                    aspect_ratio: Some("720P".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 参考图生视频。
    print_result(
        "reference_to_video",
        CreativeTaskType::ReferenceToVideo,
        &provider
            .submit_task(
                CreativeTaskType::ReferenceToVideo,
                CreativeParams {
                    prompt: "参考这张图的风格生成视频".to_string(),
                    model: Some("wan2.7-r2v-2026-06-12".to_string()),
                    image_path: Some("https://dashscope.oss-cn-beijing.aliyuncs.com/images/dog_and_girl.jpeg".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 视频编辑（使用 happyhorse 系列，若无专用编辑模型则预期失败）。
    print_result(
        "video_edit",
        CreativeTaskType::VideoEdit,
        &provider
            .submit_task(
                CreativeTaskType::VideoEdit,
                CreativeParams {
                    prompt: "把视频转成卡通风格".to_string(),
                    model: Some("wan2.7-t2v-2026-06-12".to_string()),
                    image_path: Some("https://dashscope.oss-cn-beijing.aliyuncs.com/images/dog_and_girl.jpeg".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 参考图生视频。
    print_result(
        "video_to_video",
        CreativeTaskType::ReferenceToVideo,
        &provider
            .submit_task(
                CreativeTaskType::ReferenceToVideo,
                CreativeParams {
                    prompt: "根据输入生成一段新视频".to_string(),
                    model: Some("wan2.7-t2v-2026-06-12".to_string()),
                    image_path: Some("https://dashscope.oss-cn-beijing.aliyuncs.com/images/dog_and_girl.jpeg".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 语音合成（同步）。
    print_result(
        "text_to_speech",
        CreativeTaskType::TextToSpeech,
        &provider
            .submit_task(
                CreativeTaskType::TextToSpeech,
                CreativeParams {
                    prompt: "你好，欢迎使用语音合成服务".to_string(),
                    model: Some("cosyvoice-v1".to_string()),
                    camera_control: Some("longxiaochun".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 语音识别（异步，使用本地下载的开源音频）。
    print_result(
        "speech_to_text",
        CreativeTaskType::SpeechToText,
        &provider
            .submit_task(
                CreativeTaskType::SpeechToText,
                CreativeParams {
                    prompt: "examples/audio/sample.mp3".to_string(),
                    model: Some("qwen-audio-3.0-asr-flash-streaming".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 语音克隆（阿里云暂未实现）。
    print_result(
        "voice_clone",
        CreativeTaskType::VoiceClone,
        &provider
            .submit_task(
                CreativeTaskType::VoiceClone,
                CreativeParams {
                    prompt: "克隆音色".to_string(),
                    audio_path: Some("https://example.com/ref.wav".to_string()),
                    ..Default::default()
                },
            )
            .await,
    );

    // 音乐生成（阿里云暂未实现）。
    print_result(
        "music_generation",
        CreativeTaskType::MusicGeneration,
        &provider
            .submit_task(
                CreativeTaskType::MusicGeneration,
                CreativeParams {
                    prompt: "生成一段轻快的钢琴曲".to_string(),
                    ..Default::default()
                },
            )
            .await,
    );
}
