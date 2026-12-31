TARGET = iphone:6.1:6.0
ARCHS = armv7
GO_EASY_ON_ME = 1
THEOS ?= $(HOME)/theos
THEOS_PACKAGE_DIR_NAME = packages
include $(THEOS)/makefiles/common.mk

TOOL_NAME = musicadd
musicadd_FILES = main.m library.m
musicadd_CFLAGS = -fobjc-arc
musicadd_CODESIGN_FLAGS = -Sent.plist
musicadd_FRAMEWORKS = Foundation
musicadd_LIBRARIES = sqlite3

include $(THEOS_MAKE_PATH)/tool.mk
