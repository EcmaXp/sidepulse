"""A reply that ends in a Korean question waits for an answer."""

import unittest

from sidepulse import program_adapter


class KoreanQuestions(unittest.TestCase):
    def test_a_reply_that_ends_in_a_korean_question_is_reported_as_waiting(
        self,
    ) -> None:
        def state(reply: str) -> str:
            row = {
                "hook_event_name": "Stop",
                "session_id": "s",
                "logged_at": "2026-12-29T00:00:00Z",
                "last_assistant_message": reply,
            }
            report = program_adapter.hook_report("claude", row)
            assert report is not None
            return report["status"]["state"]

        for reply in (
            "테스트가 모두 통과했습니다.\n\n이 제목으로 커밋할까요?",
            "준비했습니다.\n\n**세 커밋을 push해도 될까요?**",
            "`main`에 병합할까요？",
            "이 두 파일을 커밋할까요? push는 하지 않습니다.",
            "더 필요한 권한이 있습니다. 추가해도 될까요?",
            "왜 실패했나요?",
        ):
            with self.subTest(reply):
                self.assertEqual(state(reply), "blocked")
        for reply in (
            "커밋했습니다.",
            "오류 없이 끝났습니다. 참고: a?b",
            "### 왜 실패했나요?\n\n캐시가 낡았기 때문입니다.",
            '"진행할까요?"라는 문구를 바꿨습니다.',
            "왜 실패했나요? 캐시가 낡았기 때문입니다.",
            "왜 느릴까요? 캐시가 없기 때문입니다.",
            "무엇이 바뀌었을까요? 설정 한 줄입니다.",
            "작업을 마쳤습니다. 더 필요한 것이 있으신가요?",
            "다른 도움이 필요하시면 알려 주세요. 더 도와드릴 일이 있을까요?",
            "All good?",
        ):
            with self.subTest(reply):
                self.assertEqual(state(reply), "done")
