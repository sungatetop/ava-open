import type { NodeTypes } from "reactflow";
import { TextInputNode, ImageInputNode, AudioInputNode, VideoInputNode } from "./InputNodes";
import {
  TextToImageNode,
  TextImageToImageNode,
  ImageEditNode,
  TextToVideoNode,
  ImageToVideoNode,
  ReferenceToVideoNode,
  VideoEditNode,
  TextToSpeechNode,
  SpeechToTextNode,
} from "./GenerationNodes";
import { FileOutputNode, ImagePreviewNode, VideoPreviewNode, AudioPreviewNode } from "./OutputNodes";
import { TextProcessNode } from "./TextProcessNode";

export const creativeNodeTypes: NodeTypes = {
  text_input: TextInputNode,
  image_input: ImageInputNode,
  audio_input: AudioInputNode,
  video_input: VideoInputNode,
  text_to_image: TextToImageNode,
  text_image_to_image: TextImageToImageNode,
  image_edit: ImageEditNode,
  text_to_video: TextToVideoNode,
  image_to_video: ImageToVideoNode,
  reference_to_video: ReferenceToVideoNode,
  video_edit: VideoEditNode,
  text_to_speech: TextToSpeechNode,
  speech_to_text: SpeechToTextNode,
  text_process: TextProcessNode,
  file_output: FileOutputNode,
  image_preview: ImagePreviewNode,
  video_preview: VideoPreviewNode,
  audio_preview: AudioPreviewNode,
};
