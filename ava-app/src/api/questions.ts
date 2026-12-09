import { api } from "./client";
import type { QuestionAnswerReply } from "../types/engine";

export const questionApi = {
  answer: (reply: QuestionAnswerReply) => api.post<void>("/v1/questions/answer", reply),
};
