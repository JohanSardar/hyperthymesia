#import <HealthKit/HealthKit.h>

NS_ASSUME_NONNULL_BEGIN
// Some public HealthKit APIs raise NSInvalidArgumentException before reaching
// their completion handlers. Return the SDK's reason to this request's caller.
NSString * _Nullable HXException(void (NS_NOESCAPE ^operation)(void));
HKSample * _Nullable HXDocument(NSData *data, NSDate *start, NSDate *end, NSDictionary *metadata, NSError **error);
HKWorkout *HXWorkout(HKWorkoutActivityType activity, NSDate *start, NSDate *end, HKQuantity * _Nullable energy, HKQuantity * _Nullable distance, NSDictionary *metadata);
NS_ASSUME_NONNULL_END
