TARGET = iphone:6.1:6.0
ARCHS = armv7
GO_EASY_ON_ME = 1
include $(THEOS)/makefiles/common.mk
TOOL_NAME = nowplaying
nowplaying_FILES = main.m
nowplaying_CFLAGS = -fobjc-arc
nowplaying_CODESIGN_FLAGS = -Sent.plist
nowplaying_FRAMEWORKS = Foundation
include $(THEOS_MAKE_PATH)/tool.mk
