TARGET = iphone:6.1:6.0
ARCHS = armv7
GO_EASY_ON_ME = 1
THEOS ?= $(HOME)/theos
include $(THEOS)/makefiles/common.mk
TOOL_NAME = mlprobe
mlprobe_FILES = main.m
mlprobe_CFLAGS = -fno-objc-arc
mlprobe_CODESIGN_FLAGS = -Sent.plist
mlprobe_LIBRARIES = sqlite3
mlprobe_FRAMEWORKS = Foundation
include $(THEOS_MAKE_PATH)/tool.mk
